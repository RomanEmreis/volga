//! Polls the streams of an HTTP/2 connection inside the connection's own task.
//!
//! hyper hands every HTTP/2 stream to an executor. With `TokioExecutor` each stream is a task of
//! its own, and on the multi-threaded runtime idle workers steal those tasks: a stream answers on
//! one thread while the connection task that writes its frames runs on another, so every response
//! wakes the connection across threads, and both sides contend on the lock of the h2 connection.
//!
//! [`StreamExecutor::Local`] keeps up to a configured number of a connection's streams in the
//! connection's task instead, and [`drive`] polls the connection and those streams together: they
//! do not contend on the lock, waking the connection costs no cross-thread notification, and the
//! frames of several streams go out in one write. The runtime still balances the load, a
//! connection with its streams at a time: a worker steals the connection task as a whole. Streams
//! over the limit are spawned as before, so a connection that carries many streams at once - one
//! from a proxy - is not confined to one thread.
//!
//! It is off unless asked for (`Http2Limits::with_max_local_streams`). With no stream to keep,
//! [`serve`] awaits the connection as it is and [`StreamExecutor::Spawn`] hands every stream to
//! `TokioExecutor`: the path from before, with no driver and no thread local involved.
//!
//! hyper calls [`Executor::execute`] synchronously, from inside the poll of the connection (a new
//! stream) or of a stream (the send half of an upgraded stream), both of which [`drive`] runs. So
//! a driver lends a queue through a thread local for the length of its poll, and the executor
//! pushes into it. A future handed over outside a driver's poll, or past the driver's limit, is
//! spawned. Nothing stays in the thread local between polls, so the connection task can move
//! between workers.
//!
//! An HTTP/1 connection has no streams to keep, and a server that speaks both protocols learns
//! which one a connection speaks only from its first bytes, which hyper reads inside the
//! connection's poll. `PrefaceDeadline` follows them against the HTTP/2 preface and tells the
//! driver through the same thread local ([`tell_protocol`]); from then on an HTTP/1 connection is
//! polled as it is, with nothing lent. A build that speaks HTTP/2 alone has no `PrefaceDeadline`
//! and no HTTP/1 connections, and keeps streams from the first poll.

use futures_util::{
    future::BoxFuture,
    stream::{FuturesUnordered, StreamExt},
};
use hyper::rt::Executor;
use hyper_util::rt::TokioExecutor;
use std::{
    cell::RefCell,
    future::{Future, poll_fn},
    mem,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::{Pin, pin},
    task::{Context, Poll},
};

/// How many times one poll of [`drive`] goes from the connection to its streams and back before
/// it yields to the other tasks of the worker
const MAX_ROUNDS: usize = 4;

thread_local! {
    /// The queue a driver lends to [`StreamExecutor::Local`] for the length of its poll
    static QUEUE: RefCell<Queue> = const {
        RefCell::new(Queue { capacity: 0, futures: Vec::new(), protocol: None })
    };
}

struct Queue {
    /// How many more futures the driver polling on this thread keeps: `0` outside a driver, so
    /// what is handed over there is spawned
    capacity: usize,
    /// The futures handed over during the poll, after those of any driver further up the stack
    futures: Vec<BoxFuture<'static, ()>>,
    /// The protocol the connection was told to speak during the poll, if it was
    protocol: Option<Protocol>,
}

/// The protocol a connection speaks, as its first bytes tell it. Only a build whose connections
/// can be either tells it
#[cfg_attr(not(any(feature = "http1", feature = "tls")), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Protocol {
    /// Anything that does not start with the HTTP/2 preface
    Http1,
    /// The HTTP/2 preface, in full
    Http2,
}

/// Tells the driver polling on this thread the protocol of its connection. `PrefaceDeadline`
/// calls it from inside the connection's poll, once the first bytes tell the protocol. Outside
/// a driver's poll it is a store that the next driver clears
#[cfg_attr(not(any(feature = "http1", feature = "tls")), allow(dead_code))]
#[inline]
pub(super) fn tell_protocol(protocol: Protocol) {
    QUEUE.with_borrow_mut(|queue| queue.protocol = Some(protocol));
}

/// The executor hyper hands the streams of a connection to
#[derive(Debug, Clone)]
pub(super) enum StreamExecutor {
    /// Every stream a task of its own, through `TokioExecutor`: the default
    Spawn(TokioExecutor),
    /// Up to the driver's limit in the connection's task: see the module docs
    Local,
}

impl StreamExecutor {
    /// The executor for a connection that keeps up to `max_local_streams` streams in its task
    #[inline]
    pub(super) fn new(max_local_streams: usize) -> Self {
        if max_local_streams == 0 {
            Self::Spawn(TokioExecutor::new())
        } else {
            Self::Local
        }
    }
}

impl<F> Executor<F> for StreamExecutor
where
    F: Future<Output = ()> + Send + 'static,
{
    #[inline]
    fn execute(&self, fut: F) {
        match self {
            Self::Spawn(executor) => executor.execute(fut),
            Self::Local => execute_local(fut),
        }
    }
}

/// Hands `fut` to the driver polling on this thread; spawns it outside a driver's poll and past
/// the driver's limit
fn execute_local<F>(fut: F)
where
    F: Future<Output = ()> + Send + 'static,
{
    let spilled = QUEUE.with_borrow_mut(|queue| {
        if queue.capacity == 0 {
            return Some(fut);
        }
        queue.capacity -= 1;
        queue.futures.push(Box::pin(fut));
        None
    });

    if let Some(fut) = spilled {
        tokio::spawn(fut);
    }
}

/// Serves `connection`, whose builder was given [`StreamExecutor::new`] of the same
/// `max_local_streams`, and passes its output to `on_end` as soon as it ends.
///
/// With no stream to keep it awaits the connection as it is. Otherwise it [`drive`]s the
/// connection with its streams, and polls the streams the connection leaves behind to their end
/// after `on_end`, so what waits on the connection is cancelled first. `tells_protocol` says
/// whether [`tell_protocol`] tells the driver the protocol of the connection, as it does wherever
/// the connection can be either.
pub(super) async fn serve<C: Future>(
    connection: C,
    max_local_streams: usize,
    tells_protocol: bool,
    on_end: impl FnOnce(C::Output),
) {
    if max_local_streams == 0 {
        on_end(connection.await);
    } else {
        let (output, streams) = drive(connection, max_local_streams, tells_protocol).await;
        on_end(output);
        streams.finish().await;
    }
}

/// Polls `connection` together with the streams it hands over to [`StreamExecutor::Local`], up
/// to `max` of them at a time, until the connection ends.
///
/// Returns the connection's output as soon as it ends, before the streams it leaves behind do;
/// [`LocalStreams::finish`] then polls those streams to their end.
async fn drive<C: Future>(
    connection: C,
    max: usize,
    tells_protocol: bool,
) -> (C::Output, LocalStreams) {
    let mut connection = pin!(connection);
    let mut streams = LocalStreams::new(max, tells_protocol);
    let output = poll_fn(|cx| streams.poll_connection(connection.as_mut(), cx)).await;
    (output, streams)
}

/// How a driver polls its connection
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// The protocol is not known yet: as [`Mode::Local`], until [`tell_protocol`] tells it
    Unknown,
    /// HTTP/2: with the streams it keeps, the queue lent for each poll
    Local,
    /// HTTP/1: as it is, with nothing lent
    Direct,
}

/// The streams a connection keeps in its own task
struct LocalStreams {
    /// Made with the first stream kept, so a connection that keeps none - HTTP/1 - allocates
    /// nothing
    streams: Option<FuturesUnordered<LocalStream>>,
    /// How many streams the connection keeps at a time
    max: usize,
    mode: Mode,
}

impl LocalStreams {
    #[inline]
    fn new(max: usize, tells_protocol: bool) -> Self {
        let mode = if tells_protocol {
            Mode::Unknown
        } else {
            Mode::Local
        };
        Self {
            streams: None,
            max,
            mode,
        }
    }

    /// Polls the streams left when the connection ended until they end too, as tasks of their
    /// own would keep running past their connection. They end soon: the h2 connection is gone,
    /// so they find their streams reset. What they hand over now is spawned
    async fn finish(self) {
        if let Some(mut streams) = self.streams {
            while streams.next().await.is_some() {}
        }
    }

    /// How many more streams the connection keeps
    #[inline]
    fn capacity(&self) -> usize {
        let kept = self.streams.as_ref().map_or(0, FuturesUnordered::len);
        self.max.saturating_sub(kept)
    }

    /// Polls the connection, then the streams it handed over, and the connection again when a
    /// stream ended, since that leaves frames for it to write - which would otherwise wait for
    /// the task to be woken and scheduled again
    fn poll_connection<C: Future>(
        &mut self,
        mut connection: Pin<&mut C>,
        cx: &mut Context<'_>,
    ) -> Poll<C::Output> {
        if self.mode == Mode::Direct {
            return connection.poll(cx);
        }

        let lent = Lent::enter(self.capacity());

        for _ in 0..MAX_ROUNDS {
            let polled = connection.as_mut().poll(cx);
            lent.take(&mut self.streams);
            if self.mode == Mode::Unknown {
                self.mode = match lent.protocol() {
                    // A connection that kept a stream is HTTP/2 whatever it was told, and
                    // has to go on polling it
                    Some(Protocol::Http1) if self.streams.is_none() => Mode::Direct,
                    Some(_) => Mode::Local,
                    None => Mode::Unknown,
                };
            }
            if polled.is_ready() {
                return polled;
            }
            if !self.poll_streams(cx, &lent) {
                return Poll::Pending;
            }
            lent.set_capacity(self.capacity());
        }

        cx.waker().wake_by_ref();
        Poll::Pending
    }

    /// Polls the streams until none is ready, taking what they hand over on the way. Returns
    /// whether any of them ended
    fn poll_streams(&mut self, cx: &mut Context<'_>, lent: &Lent) -> bool {
        let mut ended = false;
        while let Some(streams) = self.streams.as_mut() {
            match streams.poll_next_unpin(cx) {
                Poll::Ready(Some(())) => ended = true,
                Poll::Ready(None) | Poll::Pending => {
                    if !lent.take(&mut self.streams) {
                        break;
                    }
                }
            }
        }
        ended
    }
}

/// A stream kept in the connection's task.
///
/// A panic stays in the stream, as it would in a task of its own: the stream ends, and the
/// connection and its other streams carry on. The panic hook has reported it already.
struct LocalStream(BoxFuture<'static, ()>);

impl Future for LocalStream {
    type Output = ();

    #[inline]
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let fut = self.0.as_mut();
        catch_unwind(AssertUnwindSafe(|| fut.poll(cx))).unwrap_or(Poll::Ready(()))
    }
}

/// The queue, lent for one poll of a driver.
///
/// [`enter`](Lent::enter) sets how many futures the driver keeps and clears the protocol told;
/// dropping it gives the queue back as the driver found it, to the driver further up the stack
/// if there is one, even when the poll panics.
struct Lent {
    /// Where the futures handed over to this driver start in the queue
    base: usize,
    /// The capacity of the driver further up the stack, `0` if there is none
    outer: usize,
    /// The protocol told to the driver further up the stack
    outer_protocol: Option<Protocol>,
}

impl Lent {
    #[inline]
    fn enter(capacity: usize) -> Self {
        QUEUE.with_borrow_mut(|queue| Self {
            base: queue.futures.len(),
            outer: mem::replace(&mut queue.capacity, capacity),
            outer_protocol: queue.protocol.take(),
        })
    }

    /// The protocol told during the poll, if one was
    #[inline]
    fn protocol(&self) -> Option<Protocol> {
        QUEUE.with_borrow(|queue| queue.protocol)
    }

    #[inline]
    fn set_capacity(&self, capacity: usize) {
        QUEUE.with_borrow_mut(|queue| queue.capacity = capacity);
    }

    /// Moves the futures handed over since the last call into `streams`. Returns whether there
    /// were any
    #[inline]
    fn take(&self, streams: &mut Option<FuturesUnordered<LocalStream>>) -> bool {
        QUEUE.with_borrow_mut(|queue| {
            if queue.futures.len() == self.base {
                return false;
            }
            let streams = streams.get_or_insert_with(FuturesUnordered::new);
            for fut in queue.futures.drain(self.base..) {
                streams.push(LocalStream(fut));
            }
            true
        })
    }
}

impl Drop for Lent {
    #[inline]
    fn drop(&mut self) {
        // Only a panic out of the connection's poll leaves futures behind. They are dropped
        // once the queue is no longer borrowed, since dropping a stream drops its handler
        let left = QUEUE.with_borrow_mut(|queue| {
            queue.capacity = self.outer;
            queue.protocol = self.outer_protocol;
            (queue.futures.len() > self.base).then(|| queue.futures.split_off(self.base))
        });
        drop(left);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::{self, Id};

    /// A future that reports the task it runs in
    async fn report_task(tx: mpsc::UnboundedSender<Id>) {
        let _ = tx.send(task::id());
    }

    /// A connection that hands `count` streams over to the executor in its first poll and ends
    /// once `done` resolves
    fn connection(
        count: usize,
        stream: impl Fn() -> BoxFuture<'static, ()>,
        mut done: oneshot::Receiver<()>,
    ) -> impl Future<Output = ()> {
        let mut handed_over = false;
        poll_fn(move |cx| {
            if !handed_over {
                handed_over = true;
                for _ in 0..count {
                    StreamExecutor::Local.execute(stream());
                }
            }
            Pin::new(&mut done).poll(cx).map(|_| ())
        })
    }

    async fn tasks_of(count: usize, max: usize) -> (Id, Vec<Id>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = oneshot::channel();
        let driver = tokio::spawn(async move {
            let conn = connection(count, || Box::pin(report_task(tx.clone())), done_rx);
            let (_, streams) = drive(conn, max, false).await;
            streams.finish().await;
            task::id()
        });

        let mut ids = Vec::with_capacity(count);
        for _ in 0..count {
            ids.push(rx.recv().await.unwrap());
        }
        done_tx.send(()).unwrap();
        (driver.await.unwrap(), ids)
    }

    #[tokio::test]
    async fn it_spawns_what_is_handed_over_outside_a_driver() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        StreamExecutor::Local.execute(report_task(tx));
        let id = rx.recv().await.unwrap();
        assert_ne!(Some(id), task::try_id());
    }

    #[tokio::test]
    async fn it_keeps_the_streams_in_the_connection_task() {
        let (driver, ids) = tasks_of(8, usize::MAX).await;
        assert!(ids.iter().all(|id| *id == driver));
    }

    #[tokio::test]
    async fn it_spawns_the_streams_over_the_limit() {
        let (driver, ids) = tasks_of(5, 2).await;
        assert_eq!(ids.iter().filter(|id| **id == driver).count(), 2);
        assert_eq!(ids.iter().filter(|id| **id != driver).count(), 3);
    }

    #[tokio::test]
    async fn it_spawns_every_stream_with_no_room() {
        let (driver, ids) = tasks_of(4, 0).await;
        assert!(ids.iter().all(|id| *id != driver));
    }

    #[tokio::test]
    async fn it_makes_room_as_streams_end() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, mut done_rx) = oneshot::channel::<()>();
        let mut round = 0;
        let conn = poll_fn(move |cx| {
            // Two streams per poll, of which one is kept: the one kept in the first round has
            // ended by the second, so the second round keeps one again
            if round < 2 {
                round += 1;
                StreamExecutor::Local.execute(report_task(tx.clone()));
                StreamExecutor::Local.execute(report_task(tx.clone()));
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            Pin::new(&mut done_rx).poll(cx).map(|_| ())
        });

        let driver = tokio::spawn(async move {
            let (_, streams) = drive(conn, 1, false).await;
            streams.finish().await;
            task::id()
        });
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(rx.recv().await.unwrap());
        }
        done_tx.send(()).unwrap();
        let driver = driver.await.unwrap();
        assert_eq!(ids.iter().filter(|id| **id == driver).count(), 2);
    }

    #[tokio::test]
    async fn it_keeps_what_a_stream_hands_over() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = oneshot::channel();
        let driver = tokio::spawn(async move {
            // The stream hands over a future of its own, as an upgraded stream hands over its
            // send half
            let stream = move || -> BoxFuture<'static, ()> {
                let tx = tx.clone();
                Box::pin(async move { StreamExecutor::Local.execute(report_task(tx)) })
            };
            let (_, streams) = drive(connection(1, stream, done_rx), usize::MAX, false).await;
            streams.finish().await;
            task::id()
        });

        let id = rx.recv().await.unwrap();
        done_tx.send(()).unwrap();
        assert_eq!(id, driver.await.unwrap());
    }

    #[tokio::test]
    async fn it_keeps_serving_the_other_streams_when_one_panics() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, done_rx) = oneshot::channel();
        let polls = Arc::new(AtomicUsize::new(0));
        let stream = {
            let polls = polls.clone();
            move || -> BoxFuture<'static, ()> {
                let tx = tx.clone();
                let n = polls.fetch_add(1, Ordering::Relaxed);
                Box::pin(async move {
                    task::yield_now().await;
                    if n == 0 {
                        panic!("handler panicked");
                    }
                    let _ = tx.send(task::id());
                })
            }
        };

        let driver = tokio::spawn(async move {
            let (output, streams) = drive(connection(3, stream, done_rx), usize::MAX, false).await;
            streams.finish().await;
            output
        });

        assert!(rx.recv().await.is_some());
        assert!(rx.recv().await.is_some());
        done_tx.send(()).unwrap();
        driver
            .await
            .expect("the driver survives a panicking stream");
    }

    #[tokio::test]
    async fn it_returns_before_the_streams_left_behind_end() {
        let (release_tx, release_rx) = oneshot::channel::<()>();
        let (ended_tx, ended_rx) = oneshot::channel::<()>();
        let mut release_rx = Some(release_rx);
        let mut ended_tx = Some(ended_tx);
        let mut handed_over = false;
        // The connection ends in its first poll, leaving a stream that waits for `release`
        let conn = poll_fn(move |_| {
            if !handed_over {
                handed_over = true;
                let release_rx = release_rx.take().unwrap();
                let ended_tx = ended_tx.take().unwrap();
                StreamExecutor::Local.execute(async move {
                    let _ = release_rx.await;
                    let _ = ended_tx.send(());
                });
            }
            Poll::Ready("ended")
        });

        let (output, streams) = drive(conn, usize::MAX, false).await;
        assert_eq!(output, "ended");
        assert_eq!(streams.capacity(), usize::MAX - 1);

        release_tx.send(()).unwrap();
        streams.finish().await;
        ended_rx
            .await
            .expect("the stream left behind ran to its end");
    }

    #[test]
    fn it_gives_the_queue_back_when_the_connection_panics() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = rt.enter();

        let conn = poll_fn(|_| -> Poll<()> {
            StreamExecutor::Local.execute(async {});
            panic!("connection panicked");
        });
        let mut streams = LocalStreams::new(usize::MAX, false);
        let mut conn = pin!(conn);
        let mut cx = Context::from_waker(std::task::Waker::noop());

        let panicked = catch_unwind(AssertUnwindSafe(|| {
            let _ = streams.poll_connection(conn.as_mut(), &mut cx);
        }));

        assert!(panicked.is_err());
        QUEUE.with_borrow(|queue| {
            assert_eq!(queue.capacity, 0);
            assert!(queue.futures.is_empty());
        });
    }

    #[test]
    fn it_gives_the_outer_driver_its_queue_back() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        let _guard = rt.enter();

        let outer = Lent::enter(3);
        StreamExecutor::Local.execute(async {});
        {
            let inner = Lent::enter(1);
            StreamExecutor::Local.execute(async {});
            let mut kept = None;
            assert!(inner.take(&mut kept));
            assert_eq!(kept.map(|kept| kept.len()), Some(1));
        }

        let mut kept = None;
        assert!(outer.take(&mut kept));
        assert_eq!(kept.map(|kept| kept.len()), Some(1));
        QUEUE.with_borrow(|queue| assert_eq!(queue.capacity, 2));
        drop(outer);
        QUEUE.with_borrow(|queue| assert_eq!(queue.capacity, 0));
    }

    #[test]
    fn it_gives_the_outer_driver_its_protocol_back() {
        let outer = Lent::enter(1);
        tell_protocol(Protocol::Http2);
        {
            let inner = Lent::enter(1);
            assert_eq!(inner.protocol(), None);
            tell_protocol(Protocol::Http1);
            assert_eq!(inner.protocol(), Some(Protocol::Http1));
        }
        assert_eq!(outer.protocol(), Some(Protocol::Http2));
        drop(outer);
        QUEUE.with_borrow(|queue| assert_eq!(queue.protocol, None));
    }

    /// A connection that is told `told` in its first poll, after handing over `before` streams,
    /// and hands over one more in its second poll; it ends once `done` resolves. Returns the
    /// task of the driver and of each stream, the one handed over in the second poll last
    async fn tasks_when_told(told: Option<Protocol>, before: usize) -> (Id, Vec<Id>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, mut done_rx) = oneshot::channel::<()>();
        let mut poll = 0;
        let stream_tx = tx.clone();
        let conn = poll_fn(move |cx| {
            poll += 1;
            match poll {
                1 => {
                    for _ in 0..before {
                        StreamExecutor::Local.execute(report_task(stream_tx.clone()));
                    }
                    if let Some(protocol) = told {
                        tell_protocol(protocol);
                    }
                    cx.waker().wake_by_ref();
                    Poll::Pending
                }
                2 => {
                    StreamExecutor::Local.execute(report_task(stream_tx.clone()));
                    Pin::new(&mut done_rx).poll(cx).map(|_| ())
                }
                _ => Pin::new(&mut done_rx).poll(cx).map(|_| ()),
            }
        });
        drop(tx);

        let driver = tokio::spawn(async move {
            let (_, streams) = drive(conn, usize::MAX, true).await;
            streams.finish().await;
            task::id()
        });
        let mut ids = Vec::new();
        for _ in 0..=before {
            ids.push(rx.recv().await.unwrap());
        }
        done_tx.send(()).unwrap();
        (driver.await.unwrap(), ids)
    }

    #[tokio::test]
    async fn it_polls_a_connection_told_http1_as_it_is() {
        let (driver, ids) = tasks_when_told(Some(Protocol::Http1), 0).await;
        assert_ne!(ids[0], driver, "an HTTP/1 connection kept a stream");
    }

    #[tokio::test]
    async fn it_keeps_the_streams_of_a_connection_told_http2() {
        let (driver, ids) = tasks_when_told(Some(Protocol::Http2), 1).await;
        assert!(ids.iter().all(|id| *id == driver));
    }

    #[tokio::test]
    async fn it_keeps_streams_until_the_protocol_is_told() {
        let (driver, ids) = tasks_when_told(None, 1).await;
        assert!(ids.iter().all(|id| *id == driver));
    }

    #[tokio::test]
    async fn it_goes_on_polling_a_stream_kept_before_http1_was_told() {
        // Cannot happen with hyper, which hands no stream over on HTTP/1: the stream would hang
        let (driver, ids) = tasks_when_told(Some(Protocol::Http1), 1).await;
        assert!(ids.iter().all(|id| *id == driver));
    }

    /// With the real `PrefaceDeadline`: a connection reads what the client sent in its first
    /// poll, then hands over a stream. Returns whether the stream ran in the driver's task
    #[cfg(any(feature = "http1", feature = "tls"))]
    async fn keeps_a_stream_after_reading(
        sent: &'static [u8],
        timeout: Option<std::time::Duration>,
    ) -> bool {
        use super::super::preface::PrefaceDeadline;
        use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf, duplex};

        let (mut client, server) = duplex(64);
        client.write_all(sent).await.unwrap();
        let mut io = PrefaceDeadline::new(server, timeout, true);

        let (tx, mut rx) = mpsc::unbounded_channel();
        let (done_tx, mut done_rx) = oneshot::channel::<()>();
        let mut read = false;
        let mut handed_over = false;
        let conn = poll_fn(move |cx| {
            if !read {
                let mut bytes = [0u8; 64];
                let mut buf = ReadBuf::new(&mut bytes);
                if Pin::new(&mut io).poll_read(cx, &mut buf).is_pending() {
                    return Poll::Pending;
                }
                read = true;
                cx.waker().wake_by_ref();
                return Poll::Pending;
            }
            if !handed_over {
                handed_over = true;
                StreamExecutor::Local.execute(report_task(tx.clone()));
            }
            Pin::new(&mut done_rx).poll(cx).map(|_| ())
        });

        let driver = tokio::spawn(async move {
            let (_, streams) = drive(conn, usize::MAX, true).await;
            streams.finish().await;
            task::id()
        });
        let id = rx.recv().await.unwrap();
        done_tx.send(()).unwrap();
        drop(client);
        id == driver.await.unwrap()
    }

    #[cfg(any(feature = "http1", feature = "tls"))]
    #[tokio::test]
    async fn it_tells_http1_apart_by_its_first_bytes() {
        let timeout = Some(std::time::Duration::from_secs(5));
        assert!(!keeps_a_stream_after_reading(b"GET / HTTP/1.1\r\n", timeout).await);
        assert!(!keeps_a_stream_after_reading(b"GET / HTTP/1.1\r\n", None).await);
    }

    #[cfg(any(feature = "http1", feature = "tls"))]
    #[tokio::test]
    async fn it_tells_http2_apart_by_its_preface() {
        let preface = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
        assert!(
            keeps_a_stream_after_reading(preface, Some(std::time::Duration::from_secs(5))).await
        );
        assert!(keeps_a_stream_after_reading(preface, None).await);
    }
}
