//! API de la v2: opciones de síntesis, ráfagas, pantalla, puerto serie y evaluador.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use fpga_core::examples::example;
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn call(app: &Router, req: Request<Body>) -> (StatusCode, Value) {
    let r = app.clone().oneshot(req).await.expect("respuesta");
    let status = r.status();
    let body = r.into_body().collect().await.expect("cuerpo").to_bytes();
    (status, serde_json::from_slice(&body).expect("JSON"))
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    post_raw(app, uri, body.to_string()).await
}

async fn post_raw(app: &Router, uri: &str, body: String) -> (StatusCode, Value) {
    let req = Request::post(uri).header(header::CONTENT_TYPE, "application/json").body(body.into());
    call(app, req.expect("petición")).await
}

async fn ok(app: &Router, uri: &str, body: Value) -> Value {
    let (s, v) = post(app, uri, body).await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)), "{uri}: {v}");
    v
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    call(app, Request::get(uri).body(Body::empty()).expect("petición")).await
}

/// Petición de síntesis de un ejemplo en su chip recomendado, con campos adicionales.
fn design(id: &str, extra: Value) -> Value {
    let e = example(id).expect("ejemplo");
    let mut v = json!({ "source": e.verilog, "pcf": e.pcf, "device_id": e.recommended_device });
    v.as_object_mut().expect("objeto").extend(extra.as_object().expect("objeto").clone());
    v
}

fn decode(v: &Value) -> Vec<u8> {
    let digits = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in v.as_str().expect("base64").chars().filter(|&c| c != '=') {
        acc = acc << 6 | digits.find(c).expect("dígito base64") as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

#[tokio::test]
async fn synthesis_options_change_the_implementation() {
    let app = fpga_server::api::router();
    let id = "09_mini_systolic_2x2";
    let on = ok(&app, "/api/synthesize", design(id, json!({}))).await;
    let off = ok(&app, "/api/synthesize", design(id, json!({ "use_dsp": false, "use_carry_chains": false }))).await;
    let dsp = |v: &Value| v["utilization"].as_array().and_then(|r| r.iter().find(|r| r["kind"] == "DSP").cloned());
    assert_eq!(dsp(&on).expect("DSP")["used"], 4);
    assert_eq!(dsp(&off).expect("DSP")["used"], 0);
    assert!(on["stats"]["luts"].as_u64() < off["stats"]["luts"].as_u64());
    assert_eq!(on["floorplan"]["dsps"].as_array().map(Vec::len), Some(4));
    assert!(on["floorplan"]["carries"].as_array().is_some_and(|c| c.len() >= 32));
    assert_eq!(off["floorplan"]["dsps"], json!([]));
    assert_eq!(on["timing"]["target_freq_mhz"], 50.0);
    assert_eq!(on["timing"]["status"], "TIMING PASS");
    assert_eq!(on["options"], json!({ "use_dsp": true, "use_carry_chains": true, "target_freq_mhz": 50.0 }));
    assert_eq!(on["peripherals"], json!({ "vga": true, "uart": false }));

    let fast = ok(&app, "/api/synthesize", design(id, json!({ "target_freq_mhz": 400 }))).await;
    assert_eq!(fast["timing"]["status"], "TIMING VIOLATION");
    assert!(fast["timing"]["setup_slack_ns"].as_f64().is_some_and(|s| s < 0.0));
    let pll = json!({ "pll": { "clk_in_mhz": 12, "mul": 25, "div": 3 } });
    assert_eq!(ok(&app, "/api/synthesize", design(id, pll)).await["timing"]["target_freq_mhz"], 100.0);
}

#[tokio::test]
async fn bad_options_are_refused() {
    let app = fpga_server::api::router();
    for (extra, text) in [
        (json!({ "target_freq_mhz": 0 }), "frecuencia"),
        (json!({ "target_freq_mhz": -50 }), "frecuencia"),
        (json!({ "target_freq_mhz": 1e300 }), "frecuencia"),
        (json!({ "target_freq_mhz": "NaN" }), "número"),
        (json!({ "use_dsp": 1 }), "true o false"),
        (json!({ "uart_cycles_per_bit": 0 }), "ciclos por bit"),
        (json!({ "uart_cycles_per_bit": 70000 }), "ciclos por bit"),
        (json!({ "pll": { "clk_in_mhz": 12, "mul": 1, "div": 0 } }), "PLL"),
        (json!({ "pll": { "clk_in_mhz": 12, "mul": 1, "div": 1 }, "target_freq_mhz": 3 }), "no los dos"),
    ] {
        let (s, v) = post(&app, "/api/synthesize", design("01_alu_8bit", extra.clone())).await;
        assert_eq!((s, &v["ok"]), (StatusCode::BAD_REQUEST, &json!(false)), "{extra}: {v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains(text)), "{extra}: {v}");
    }
    for number in ["NaN", "Infinity", "1e999"] {
        let body = format!(r#"{{ "source": "", "device_id": "edu1k", "target_freq_mhz": {number} }}"#);
        assert_eq!(post_raw(&app, "/api/synthesize", body).await.0, StatusCode::BAD_REQUEST, "{number}");
    }
}

#[tokio::test]
async fn bursts_paint_the_screen() {
    let app = fpga_server::api::router();
    ok(&app, "/api/synthesize", design("07_vga_bouncing_box", json!({}))).await;
    let v = ok(&app, "/api/sim/run-burst", json!({ "cycles": 4097 })).await;
    assert_eq!((&v["cycles_run"], &v["cycle"]), (&json!(4097), &json!(4097)));
    assert_eq!((&v["vga"]["dirty"], &v["vga"]["pixel_writes"]), (&json!(true), &json!(4096)));
    let frame = decode(&v["vga"]["rgb"]);
    assert_eq!(frame.len(), 64 * 64 * 3);
    assert!(frame.chunks(3).any(|p| p == [255, 255, 255]), "el borde de la caja es blanco");
    // Sin cambios no se reenvía la imagen, pero se puede pedir.
    let v = ok(&app, "/api/sim/run-burst", json!({ "cycles": 1, "fast_mode": false, "samples": 16 })).await;
    assert_eq!((&v["vga"]["dirty"], &v["vga"]["rgb"]), (&json!(false), &Value::Null));
    assert_eq!(v["waves"]["cycles"].as_array().map(Vec::len), Some(2));
    let (s, v) = get(&app, "/api/board/vga").await;
    assert_eq!((s, &v["ok"]), (StatusCode::OK, &json!(true)));
    assert_eq!(decode(&v["rgb"]), frame);
    // Con `vga_since` solo se recibe la imagen que falta, también al avanzar paso a paso.
    let (_, v) = get(&app, "/api/sim/state?vga_since=0&uart_since=0").await;
    assert_eq!((decode(&v["vga"]["rgb"]), &v["uart"]["used"]), (frame.clone(), &json!(false)));
    let seen = &v["vga"]["pixel_writes"];
    let (_, v) = get(&app, &format!("/api/sim/state?vga_since={seen}")).await;
    assert_eq!((&v["vga"]["rgb"], &v["uart"]), (&Value::Null, &Value::Null));
    let v = ok(&app, "/api/sim/step", json!({ "cycles": 3, "vga_since": seen })).await;
    assert_eq!(decode(&v["vga"]["rgb"]).len(), frame.len());
    // Al reiniciar, la pantalla se borra.
    ok(&app, "/api/sim/reset", json!({})).await;
    assert!(decode(&get(&app, "/api/board/vga").await.1["rgb"]).iter().all(|&b| b == 0));
}

#[tokio::test]
async fn the_serial_terminal_round_trips() {
    let app = fpga_server::api::router();
    for cycles_per_bit in [8, 13] {
        let mut req = design("08_uart_echo_fsm", json!({ "uart_cycles_per_bit": cycles_per_bit }));
        let source = req["source"].as_str().expect("fuente");
        let source = source.replace("CYCLES_PER_BIT = 8", &format!("CYCLES_PER_BIT = {cycles_per_bit}"));
        req["source"] = json!(source);
        ok(&app, "/api/synthesize", req).await;
        let v = ok(&app, "/api/board/uart/send", json!({ "text": "hola ñ", "bytes": [33, 200] })).await;
        assert_eq!((&v["queued"], &v["pending"], &v["received"]), (&json!(9), &json!(9), &json!(0)));
        let v = ok(&app, "/api/sim/run-burst", json!({ "cycles": 4000 })).await;
        assert_eq!((&v["uart"]["received"], &v["uart"]["pending"]), (&json!(9), &json!(0)));
        assert_eq!(decode(&v["uart"]["data"]), [b"HOLA \xC3\xB1!", &[200u8][..]].concat());
        assert_eq!(v["uart"]["text"], "HOLA ñ!\u{fffd}");
        let (_, v) = get(&app, "/api/board/uart?uart_since=8").await;
        assert_eq!((decode(&v["data"]), &v["start"]), (vec![200], &json!(8)));
    }
}

#[tokio::test]
async fn hostile_board_requests_are_refused() {
    let app = fpga_server::api::router();
    assert_eq!(post(&app, "/api/sim/run-burst", json!({ "cycles": 1 })).await.0, StatusCode::CONFLICT);
    assert_eq!(get(&app, "/api/board/vga").await.0, StatusCode::CONFLICT);
    ok(&app, "/api/synthesize", design("08_uart_echo_fsm", json!({}))).await;
    for body in ["0", "50001", "-1", "1e30", "99999999999999999999", "1.5", "\"8\"", "null"] {
        let (s, v) = post_raw(&app, "/api/sim/run-burst", format!("{{\"cycles\":{body}}}")).await;
        assert_eq!((s, &v["ok"]), (StatusCode::BAD_REQUEST, &json!(false)), "{body}: {v}");
    }
    assert_eq!(post_raw(&app, "/api/sim/run-burst", "{}".into()).await.0, StatusCode::BAD_REQUEST);
    for body in [
        json!({}),
        json!({ "text": "a".repeat(1 << 20) }),
        json!({ "text": "a".repeat(5 << 20) }),
        json!({ "bytes": [256] }),
        json!({ "text": 7 }),
        json!({ "uart_cycles_per_bit": 1 }),
    ] {
        let (s, v) = post(&app, "/api/board/uart/send", body).await;
        assert_eq!((s, &v["ok"]), (StatusCode::BAD_REQUEST, &json!(false)), "{v}");
    }
    // Nada de lo anterior ha tocado la placa.
    let (_, v) = get(&app, "/api/board/uart").await;
    assert_eq!((&v["pending"], &v["cycles_per_bit"]), (&json!(0), &json!(8)));
    // Un diseño sin puerto serie no acepta texto.
    ok(&app, "/api/synthesize", design("01_alu_8bit", json!({}))).await;
    assert_eq!(post(&app, "/api/board/uart/send", json!({ "text": "a" })).await.0, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn presets_grade_their_examples() {
    let app = fpga_server::api::router();
    let (_, v) = get(&app, "/api/grade/presets").await;
    let presets = v["presets"].as_array().expect("lista").clone();
    assert_eq!(presets.len(), 4);
    for p in presets {
        let e = example(p["example"].as_str().expect("ejemplo")).expect("ejemplo");
        // Por nombre, como texto o como objeto: lo mismo.
        let text = p["suite"].as_str().expect("texto");
        let object: Value = serde_json::from_str(text).expect("JSON");
        for suite in [json!({ "preset": p["id"] }), json!({ "suite": text }), json!({ "suite": object })] {
            let mut body = json!({ "source": e.verilog, "pcf": e.pcf });
            body.as_object_mut().expect("objeto").extend(suite.as_object().expect("objeto").clone());
            let v = ok(&app, "/api/grade", body).await;
            assert_eq!((&v["approved"], &v["score"]), (&json!(true), &v["max_score"]), "{v}");
        }
    }
    let wrong = example("01_alu_8bit").expect("ejemplo").verilog.replace("a | b", "a");
    let v = ok(&app, "/api/grade", json!({ "source": wrong, "preset": "alu", "device_id": "edu1k" })).await;
    assert_eq!((&v["approved"], &v["failed"], &v["constraints"][0]["ok"]), (&json!(false), &json!(2), &json!(false)));
}

#[tokio::test]
async fn hostile_suites_are_refused() {
    let app = fpga_server::api::router();
    let source = example("01_alu_8bit").expect("ejemplo").verilog;
    for (body, text) in [
        (json!({}), "Falta la suite"),
        (json!({ "preset": "nada" }), "'nada'"),
        (json!({ "preset": "alu", "suite": {} }), "no los dos"),
        (json!({ "suite": "{" }), "JSON no válido"),
        (json!({ "suite": 3 }), "objeto"),
        (json!({ "suite": { "tests": [{ "cycles": 10_000_000, "expect_led": 0 }] } }), "'cycles'"),
        (json!({ "suite": { "tests": [{ "expect_vga_pixel": { "x": 999, "y": 0, "rgb": 0 } }] } }), "'x'"),
        (json!({ "preset": "alu", "device_id": "x" }), "Chip desconocido"),
        (json!({ "preset": "alu", "target_freq_mhz": 0 }), "frecuencia"),
        (json!({ "preset": "alu", "source": "module x(" }), ""),
        (json!({ "preset": "alu", "source": "module x(input a, output b); assign b = a; endmodule" }), ""),
    ] {
        let mut full = json!({ "source": source });
        full.as_object_mut().expect("objeto").extend(body.as_object().expect("objeto").clone());
        let (s, v) = post(&app, "/api/grade", full).await;
        assert_eq!((s, &v["ok"]), (StatusCode::BAD_REQUEST, &json!(false)), "{body}: {v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains(text)), "{body}: {v}");
    }
}

#[tokio::test]
async fn programs_load_by_either_name() {
    let app = fpga_server::api::router();
    ok(&app, "/api/synthesize", design("10_mini_rv32i", json!({}))).await;
    for key in ["isa", "mode"] {
        let body = json!({ "memory": "imem", key: "rv32i", "source": "li a0, 77\nsw a0, 0xFC(zero)\nfin: j fin" });
        ok(&app, "/api/bram/load", body).await;
        let v = ok(&app, "/api/sim/run-burst", json!({ "cycles": 10 })).await;
        assert_eq!((&v["board"]["leds"], &v["softcore"]["isa"]), (&json!(77), &json!("rv32i")));
    }
}
