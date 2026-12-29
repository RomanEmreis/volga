#![allow(missing_docs)]
#![cfg(all(feature = "test", feature = "openapi"))]

use serde::Deserialize;
use serde_json::{Value, json};
use volga::openapi::OpenApiSchema;
use volga::{Json, Query, ok, test::TestServer};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    New,
    Shipped,
}

#[derive(Debug, Deserialize)]
#[allow(dead_code)]
enum Delivery {
    Pickup,
    Courier { address: String },
}

/// serde picks the variant by a value it has read already, so its variants are not inferred
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
#[allow(dead_code)]
enum Payment {
    Cash,
    Card { number: String },
}

#[derive(Debug, Deserialize)]
struct Order {
    status: Status,
    delivery: Delivery,
    payment: Payment,
}

#[derive(Debug, Deserialize)]
struct Search {
    status: Option<Status>,
    page: u32,
}

async fn spec(server: &TestServer) -> Value {
    server
        .client()
        .get(server.url("/openapi.json"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

#[tokio::test]
async fn it_publishes_enums_in_a_body_and_a_query() {
    let server = TestServer::builder()
        .configure(|app| app.with_open_api(|config| config))
        .setup(|app| {
            app.map_post("/orders", async |order: Json<Order>| {
                ok!(
                    "{:?} {:?} {:?}",
                    order.status,
                    order.delivery,
                    order.payment
                )
            });
            app.map_get("/orders", async |search: Query<Search>| {
                ok!("{:?} {}", search.status, search.page)
            });
            app.use_open_api();
        })
        .build()
        .await;

    let spec = spec(&server).await;

    assert_eq!(
        spec["components"]["schemas"]["Order"]["properties"],
        json!({
            "status": { "type": "string", "enum": ["new", "shipped"] },
            "delivery": {
                "oneOf": [
                    { "type": "string", "enum": ["Pickup"] },
                    {
                        "type": "object",
                        "properties": {
                            "Courier": {
                                "type": "object",
                                "properties": { "address": { "type": "string" } },
                                "required": ["address"]
                            }
                        },
                        "required": ["Courier"],
                        "additionalProperties": false
                    }
                ]
            },
            "payment": {}
        })
    );

    let parameters = &spec["paths"]["/orders"]["get"]["parameters"];
    assert_eq!(parameters[1]["name"], "status");
    assert_eq!(parameters[1]["required"], false);
    // A query has no `null` to send
    assert_eq!(parameters[1]["schema"]["enum"], json!(["new", "shipped"]));

    // The server takes what the document describes
    let res = server
        .client()
        .post(server.url("/orders"))
        .json(&json!({
            "status": "shipped",
            "delivery": { "Courier": { "address": "1 Main St" } },
            "payment": { "type": "cash" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        res.text().await.unwrap(),
        r#"Shipped Courier { address: "1 Main St" } Cash"#
    );

    let res = server
        .client()
        .get(server.url("/orders?status=new&page=2"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.text().await.unwrap(), "Some(New) 2");

    server.shutdown().await;
}

#[tokio::test]
async fn it_publishes_a_tagged_enum_described_by_hand() {
    let server = TestServer::builder()
        .configure(|app| app.with_open_api(|config| config))
        .setup(|app| {
            let tag = |name: &str| OpenApiSchema::string().with_enum([name]);
            let payment = OpenApiSchema::one_of([
                OpenApiSchema::object()
                    .with_property("type", tag("cash"))
                    .with_required(["type"]),
                OpenApiSchema::object()
                    .with_property("type", tag("card"))
                    .with_property("number", OpenApiSchema::string())
                    .with_required(["type", "number"]),
            ]);

            app.map_post("/pay", async |payment: Json<Payment>| {
                ok!("{:?}", payment.into_inner())
            })
            .open_api(|cfg| cfg.with_request_schema(payment));
            app.use_open_api();
        })
        .build()
        .await;

    let spec = spec(&server).await;
    let body = &spec["paths"]["/pay"]["post"]["requestBody"]["content"]["application/json"];

    assert_eq!(
        body["schema"]["oneOf"][1],
        json!({
            "type": "object",
            "properties": {
                "type": { "type": "string", "enum": ["card"] },
                "number": { "type": "string" }
            },
            "required": ["type", "number"]
        })
    );

    server.shutdown().await;
}
