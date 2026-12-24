//! Peticiones hostiles contra el router real: errores limpios en español y respuestas acotadas.

use axum::body::Body;
use axum::http::{header, HeaderMap, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::time::Instant;
use tower::ServiceExt;

async fn send(app: &Router, req: Request<Body>) -> (StatusCode, HeaderMap, Vec<u8>) {
    let r = app.clone().oneshot(req).await.expect("respuesta");
    let (parts, body) = r.into_parts();
    (parts.status, parts.headers, body.collect().await.expect("cuerpo").to_bytes().to_vec())
}

async fn post(app: &Router, uri: &str, kind: &str, body: impl Into<Body>) -> (StatusCode, Value) {
    let req = Request::post(uri).header(header::CONTENT_TYPE, kind).body(body.into()).expect("petición");
    let (s, _, b) = send(app, req).await;
    (s, serde_json::from_slice(&b).expect("JSON"))
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Vec<u8>) {
    let (s, _, b) = send(app, Request::get(uri).body(Body::empty()).expect("petición")).await;
    (s, b)
}

const JSON: &str = "application/json";

#[tokio::test]
async fn malformed_requests_get_spanish_errors() {
    let app = fpga_server::api::router();
    for (uri, body, text) in [
        ("/api/synthesize", "", "JSON incompleto"),
        ("/api/synthesize", "null", "se esperaba un objeto"),
        ("/api/synthesize", "{\"source\":}", "JSON mal formado"),
        ("/api/synthesize", "{}", "falta el campo `source`"),
        ("/api/synthesize", "{\"source\":\"\\ud800\"}", "JSON mal formado"),
        ("/api/sim/step", "{\"cycles\":-1}", "se esperaba un entero positivo"),
        ("/api/sim/step", "{\"cycles\":1e99}", "se esperaba un entero positivo"),
        ("/api/sim/inputs", "{\"switches\":65536}", "de 0 a 65535"),
        ("/api/sim/inputs", "{\"reset\":\"x\"}", "true o false"),
    ] {
        let (s, v) = post(&app, uri, JSON, body).await;
        assert_eq!((s, &v["ok"]), (StatusCode::BAD_REQUEST, &json!(false)), "{body}: {v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains(text)), "{body}: {v}");
    }
    let deep = "[".repeat(300_000);
    assert_eq!(post(&app, "/api/synthesize", JSON, format!("{{\"x\":{deep}")).await.0, StatusCode::BAD_REQUEST);
    assert_eq!(post(&app, "/api/synthesize", JSON, vec![b'"', 0xff, b'"']).await.0, StatusCode::BAD_REQUEST);
    let (s, b) = get(&app, "/api/sim/state?samples=-1").await;
    let b = String::from_utf8(b).expect("utf-8");
    assert!(s == StatusCode::BAD_REQUEST && b.contains("no es un número entero"), "{b}");
}

#[tokio::test]
async fn oversized_bodies_are_refused() {
    let app = fpga_server::api::router();
    let chunk = axum::body::Bytes::from(vec![b' '; 1 << 20]);
    for (uri, mb, max) in [("/api/synthesize", 21, "20 MB"), ("/api/sim/step", 3, "2 MB")] {
        let (s, v) = post(&app, uri, JSON, chunk.repeat(mb)).await;
        assert_eq!(s, StatusCode::PAYLOAD_TOO_LARGE);
        assert!(v["error"].as_str().is_some_and(|e| e.contains(max)), "{v}");
    }
}

/// Cada cuerpo reservaba memoria a trozos: varios a medias se bloqueaban entre sí y fallaban todos.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_large_bodies_take_turns() {
    let app = fpga_server::api::router();
    let body = axum::body::Bytes::from(json!({ "source": "/".repeat(15 << 20), "device_id": "lab4k" }).to_string());
    let start = Instant::now();
    let jobs: Vec<_> = (0..8)
        .map(|_| {
            let (app, body) = (app.clone(), body.clone());
            tokio::spawn(async move { post(&app, "/api/synthesize", JSON, body).await.0 })
        })
        .collect();
    for j in jobs {
        assert_eq!(j.await.expect("tarea"), StatusCode::BAD_REQUEST);
    }
    assert!(start.elapsed().as_secs() < 20, "{:?}", start.elapsed());
}

/// Otra página web puede enviar formularios y `text/plain` sin permiso, pero no JSON.
#[tokio::test]
async fn cross_site_requests_are_refused() {
    let app = fpga_server::api::router();
    for kind in ["text/plain", "application/x-www-form-urlencoded", "multipart/form-data; boundary=x", ""] {
        let (s, v) = post(&app, "/api/sim/reset", kind, "{}").await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{kind}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("application/json")), "{v}");
    }
    assert_eq!(post(&app, "/api/sim/reset", "application/json; charset=utf-8", "{}").await.0, StatusCode::CONFLICT);
    let preflight = Request::options("/api/synthesize")
        .header(header::ORIGIN, "http://otra.example")
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .body(Body::empty())
        .expect("petición");
    let (s, h, _) = send(&app, preflight).await;
    assert_eq!(s, StatusCode::METHOD_NOT_ALLOWED);
    assert!(!h.contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN));
}

/// Con miles de señales, `samples=1024` llegó a ocupar gigabytes.
#[tokio::test]
async fn waves_of_thousands_of_signals_are_bounded() {
    let app = fpga_server::api::router();
    let source = "module t(input clk, input [15:0] sw, output [15:0] led);
        reg [15:0] r; always @(posedge clk) r <= r + 1; assign led = r;
        genvar i; generate for (i = 0; i < 5000; i = i + 1) begin : g wire w = r[i % 4]; end endgenerate
        endmodule";
    let body = json!({ "source": source, "device_id": "lab4k" }).to_string();
    let (s, v) = post(&app, "/api/synthesize", JSON, body).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(post(&app, "/api/sim/step", JSON, "{\"cycles\":3000}").await.0, StatusCode::OK);
    let (s, all) = get(&app, "/api/sim/state?samples=1024").await;
    assert_eq!(s, StatusCode::OK);
    assert!(all.len() < 8 << 20, "{}", all.len());
    // Con pocas señales la ventana sigue completa, y los índices repetidos no la multiplican.
    let (_, few) = get(&app, &format!("/api/sim/state?samples=1024&signals=2,1,{}999999", "1,".repeat(500))).await;
    let v: Value = serde_json::from_slice(&few).expect("JSON");
    let index: Vec<_> =
        v["waves"]["signals"].as_array().expect("señales").iter().map(|s| s["index"].as_u64()).collect();
    assert_eq!(index, [Some(1), Some(2)]);
    assert!(v["waves"]["cycles"].as_array().is_some_and(|c| c.len() > 1000), "{}", v["waves"]["cycles"]);
}

/// Mientras el servidor sintetiza sin descanso, las placas de los demás responden.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simulations_do_not_wait_for_the_synthesis_queue() {
    let app = fpga_server::api::router();
    let e = fpga_core::examples::example("06_mini_arm32").expect("ejemplo");
    let body = |s: &str| json!({ "source": e.verilog, "pcf": e.pcf, "device_id": "lab4k", "session": s }).to_string();
    assert_eq!(post(&app, "/api/synthesize", JSON, body("alumno")).await.0, StatusCode::OK);
    let start = Instant::now();
    let jobs: Vec<_> = (0..12)
        .map(|i| {
            let (app, body) = (app.clone(), body(&format!("s{i}")));
            tokio::spawn(async move { post(&app, "/api/synthesize", JSON, body).await.0 })
        })
        .collect();
    tokio::task::yield_now().await;
    let (s, v) = post(&app, "/api/sim/step", JSON, "{\"session\":\"alumno\",\"cycles\":10}").await;
    let step = start.elapsed();
    assert_eq!((s, &v["cycles_run"]), (StatusCode::OK, &json!(10)));
    for j in jobs {
        assert_eq!(j.await.expect("tarea"), StatusCode::OK);
    }
    assert!(step < start.elapsed() / 2, "el paso ha esperado {step:?} de {:?}", start.elapsed());
}
