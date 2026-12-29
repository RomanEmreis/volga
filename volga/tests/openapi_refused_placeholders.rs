#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "openapi"))]

use serde::Deserialize;
use serde_json::{Value, json};
use std::net::IpAddr;
use volga::{Json, Query, ok, test::TestServer};

/// `ip` reads a string and refuses an empty one, which is what a schema is inferred with
#[derive(Deserialize)]
struct Host {
    ip: IpAddr,
    name: String,
}

#[derive(Deserialize)]
struct Lookup {
    ip: IpAddr,
    page: Option<u32>,
}

#[tokio::test]
async fn it_publishes_every_field_of_inputs_that_refuse_an_empty_value() {
    let server = TestServer::builder()
        .configure(|app| app.with_open_api(|config| config))
        .setup(|app| {
            app.map_post("/hosts", async |host: Json<Host>| {
                ok!("{} {}", host.name, host.ip)
            });
            app.map_get("/hosts", async |lookup: Query<Lookup>| {
                ok!("{} {}", lookup.ip, lookup.page.unwrap_or(1))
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

    let body = &spec["paths"]["/hosts"]["post"]["requestBody"]["content"]["application/json"];
    assert_eq!(
        body["schema"],
        json!({ "$ref": "#/components/schemas/Host" })
    );
    assert_eq!(
        spec["components"]["schemas"]["Host"],
        json!({
            "type": "object",
            "properties": {
                "ip": { "type": "string" },
                "name": { "type": "string" }
            },
            "required": ["ip", "name"]
        })
    );
    // The server would refuse an example with an empty `ip`
    assert!(body.get("example").is_none());

    let parameters = spec["paths"]["/hosts"]["get"]["parameters"]
        .as_array()
        .expect("query parameters")
        .iter()
        .map(|p| (p["name"].clone(), p["required"].clone()))
        .collect::<Vec<_>>();
    assert_eq!(
        parameters,
        [(json!("ip"), json!(true)), (json!("page"), json!(false))]
    );

    // The types themselves are read as they always were
    let res = server
        .client()
        .post(server.url("/hosts"))
        .json(&json!({ "ip": "10.0.0.1", "name": "db" }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), "db 10.0.0.1");

    let res = server
        .client()
        .get(server.url("/hosts?ip=10.0.0.1"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), "10.0.0.1 1");

    server.shutdown().await;
}
