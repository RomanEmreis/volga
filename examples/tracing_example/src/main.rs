//! Run with:
//!
//! ```no_rust
//! cargo run -p tracing_example
//! ```

use std::time::Duration;
use tracing::{error, info, trace};
use tracing_subscriber::prelude::*;
use volga::{
    App,
    error::Error,
    middleware::{HttpContext, NextFn},
    status,
};

#[tokio::main]
async fn main() -> std::io::Result<()> {
    // Configuring tracing output to the stdout
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer())
        .init();

    let mut app = App::new()
        // Configuring tracing, with a warning for a request that holds a runtime worker
        // for more than 5 ms without yielding
        .with_tracing(|tracing| {
            tracing
                .with_header()
                .with_header_name("x-span-id")
                .with_slow_poll_warning(Duration::from_millis(5))
        });

    // Global error handler will be in the request span scope
    app.map_err(|err: Error| async move {
        error!("{err}");
        status!(err.status().as_u16())
    });

    // Middleware will be in the request span scope
    app.attach(|ctx: HttpContext, next: NextFn| async move {
        trace!("trace middleware");
        next(ctx).await
    });

    // Request handlers will be in the request span scope

    app.map_get("/error", || async {
        Err::<(), _>(Error::client_error("Hello from always failing handler"))
    });

    app.map_get("/tracing", || async {
        info!("handling the request!");
        "Done!"
    });

    // Blocks the worker that polls the request for 50 ms, so it logs a slow poll warning;
    // wrapped in `volga::blocking`, it would not
    app.map_get("/blocking", || {
        std::thread::sleep(Duration::from_millis(50));
        "Done, but the worker was blocked"
    });

    app.run().await
}
