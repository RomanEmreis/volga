#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "openapi"))]

use serde::Deserialize;
use serde_json::{Value, json};
use volga::{Json, Query, ok, test::TestServer};

#[derive(Deserialize)]
struct Category {
    name: String,
    children: Vec<Category>,
}

impl Category {
    fn count(&self) -> usize {
        1 + self.children.iter().map(Category::count).sum::<usize>()
    }
}

#[derive(Deserialize)]
struct Filter {
    field: String,
    and: Option<Box<Filter>>,
}

#[tokio::test]
async fn it_serves_a_route_whose_body_contains_itself() {
    let server = TestServer::builder()
        .setup(|app| {
            app.map_post("/categories", async |root: Json<Category>| {
                ok!("{} {}", root.name, root.count())
            });
        })
        .build()
        .await;

    let res = server
        .client()
        .post(server.url("/categories"))
        .json(&json!({
            "name": "root",
            "children": [
                { "name": "a", "children": [{ "name": "b", "children": [] }] },
                { "name": "c", "children": [] }
            ]
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), "root 4");

    server.shutdown().await;
}

#[tokio::test]
async fn it_publishes_inputs_that_contain_themselves() {
    let server = TestServer::builder()
        .configure(|app| app.with_open_api(|config| config))
        .setup(|app| {
            app.map_post("/categories", async |root: Json<Category>| {
                ok!("{} {}", root.name, root.count())
            });
            app.map_get("/search", async |filter: Query<Filter>| {
                ok!("{} {}", filter.field, filter.and.is_some())
            });
            app.use_open_api();
        })
        .build()
        .await;

    let spec: Value = server
        .client()
        .get(server.url("/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();

    let body = &spec["paths"]["/categories"]["post"]["requestBody"]["content"]["application/json"];
    assert_eq!(
        body["schema"],
        json!({ "$ref": "#/components/schemas/Category" })
    );
    assert_eq!(
        spec["components"]["schemas"]["Category"]["properties"],
        json!({
            "name": { "type": "string" },
            "children": {
                "type": "array",
                "items": { "type": "object", "title": "Category" }
            }
        })
    );

    let parameters = spec["paths"]["/search"]["get"]["parameters"]
        .as_array()
        .expect("query parameters")
        .iter()
        .map(|p| (p["name"].clone(), p["required"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        parameters,
        [(json!("and"), json!(false)), (json!("field"), json!(true)),]
    );

    // The example the spec offers is one the server accepts
    let res = server
        .client()
        .post(server.url("/categories"))
        .json(&body["example"])
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200);

    server.shutdown().await;
}
