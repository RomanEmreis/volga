use volga::{App, di::Dc};

#[derive(Default)]
struct Db;

struct Repo {
    _db: Dc<Db>,
}

fn main() {
    let mut app = App::new();
    app.add_singleton(Db);
    // A factory with arguments returns `Result<Repo, Error>`, not `Repo`
    app.add_scoped_factory(|db: Dc<Db>| Repo { _db: db });
}
