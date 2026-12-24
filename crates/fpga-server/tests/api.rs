//! Integración HTTP sobre el router real (sin abrir sockets).

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use axum::Router;
use fpga_core::examples::{example, programs};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use tower::ServiceExt;

async fn raw(app: &Router, req: Request<Body>) -> (StatusCode, String, String) {
    let r = app.clone().oneshot(req).await.expect("respuesta");
    let kind = r.headers().get(header::CONTENT_TYPE).and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let status = r.status();
    let body = r.into_body().collect().await.expect("cuerpo").to_bytes();
    (status, kind, String::from_utf8(body.to_vec()).expect("utf-8"))
}

async fn get(app: &Router, uri: &str) -> (StatusCode, Value) {
    let (s, _, b) = raw(app, Request::get(uri).body(Body::empty()).expect("petición")).await;
    (s, serde_json::from_str(&b).expect("JSON"))
}

async fn post_text(app: &Router, uri: &str, body: String) -> (StatusCode, Value) {
    let req = Request::post(uri).header(header::CONTENT_TYPE, "application/json").body(Body::from(body));
    let (s, _, b) = raw(app, req.expect("petición")).await;
    (s, serde_json::from_str(&b).expect("JSON"))
}

async fn post(app: &Router, uri: &str, body: Value) -> (StatusCode, Value) {
    post_text(app, uri, body.to_string()).await
}

async fn synth(app: &Router, id: &str, device: &str) -> (StatusCode, Value) {
    let e = example(id).expect("ejemplo");
    post(app, "/api/synthesize", json!({ "source": e.verilog, "pcf": e.pcf, "device_id": device })).await
}

fn codes(v: &Value) -> Vec<&str> {
    v["diagnostics"].as_array().into_iter().flatten().filter_map(|d| d["code"].as_str()).collect()
}

#[tokio::test]
async fn catalogue_and_static_files() {
    let app = fpga_server::api::router();
    let (s, v) = get(&app, "/api/health").await;
    assert_eq!((s, &v["status"]), (StatusCode::OK, &json!("ok")));
    let (_, v) = get(&app, "/api/devices").await;
    let luts: Vec<_> = v["devices"].as_array().expect("chips").iter().map(|d| d["lut4"].as_u64()).collect();
    assert_eq!(luts, [Some(256), Some(1024), Some(4096)]);
    let (_, v) = get(&app, "/api/examples").await;
    assert_eq!(v["examples"].as_array().map(Vec::len), Some(10));
    assert_eq!(v["programs"].as_array().map(Vec::len), Some(6));

    let page = Request::get("/").body(Body::empty()).expect("petición");
    let (s, kind, body) = raw(&app, page).await;
    assert_eq!(s, StatusCode::OK);
    assert!(kind.starts_with("text/html") && body.contains("fpga-studio"));
    for asset in body.split('"').filter(|a| a.starts_with("/css/") || a.starts_with("/js/")) {
        let (s, kind, _) = raw(&app, Request::get(asset).body(Body::empty()).expect("petición")).await;
        assert_eq!(s, StatusCode::OK, "{asset}");
        assert!(
            kind.starts_with(if asset.ends_with(".css") { "text/css" } else { "text/javascript" }),
            "{asset}: {kind}"
        );
    }
    for bad in ["/no-existe", "/../Cargo.toml", "/%2e%2e/Cargo.toml"] {
        let (s, ..) = raw(&app, Request::get(bad).body(Body::empty()).expect("petición")).await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{bad}");
    }
    assert_eq!(get(&app, "/api/nada").await.0, StatusCode::NOT_FOUND);
    assert_eq!(get(&app, "/api/synthesize").await.0, StatusCode::METHOD_NOT_ALLOWED);
}

#[tokio::test]
async fn synthesize_reports_everything_the_ui_needs() {
    let app = fpga_server::api::router();
    let (s, v) = synth(&app, "02_traffic_fsm", "tiny256").await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["timing"]["fmax_mhz"].as_f64().is_some_and(|f| f > 10.0));
    let fp = &v["floorplan"];
    assert_eq!(fp["luts"].as_array().map(Vec::len), v["stats"]["luts"].as_u64().map(|n| n as usize));
    assert!(fp["routes"].as_array().is_some_and(|r| !r.is_empty()));
    assert!(v["timing"]["path"].as_array().is_some_and(|p| p.len() >= 2));
    assert!(!v["signals"].as_array().expect("señales").is_empty());
    // El informe se puede recuperar tras recargar la página.
    let (s, again) = get(&app, "/api/report").await;
    assert_eq!((s, &again["floorplan"]), (StatusCode::OK, fp));
}

#[tokio::test]
async fn invalid_requests_are_clean_400s() {
    let app = fpga_server::api::router();
    let cases = [
        ("module t(input a, output y); assign y = a &; endmodule", "SYNTAX"),
        ("module t(output y); wire a; assign a = ~a; assign y = a; endmodule", "COMB_LOOP"),
        ("module t(input [100000:0] a, output y); assign y = ^a; endmodule", "WIDTH_LIMIT"),
        ("module t(input a, output y); t u(.a(a), .y(y)); endmodule", "RECURSION"),
        ("", ""),
        ("{\"modules\": ", "SYNTAX"),
        ("{\"modules\": {\"t\": {\"cells\": 3}}}", ""),
    ];
    for (src, code) in cases {
        let (s, v) = post(&app, "/api/synthesize", json!({ "source": src, "device_id": "edu1k" })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{src}: {v}");
        assert_eq!(v["ok"], json!(false));
        assert!(v["error"].as_str().is_some_and(|e| !e.is_empty()));
        assert!(code.is_empty() || codes(&v).contains(&code), "{src}: {v}");
    }
    let (_, v) =
        post(&app, "/api/synthesize", json!({ "source": "module t;\n  wire x\nendmodule", "device_id": "edu1k" }))
            .await;
    let d = &v["diagnostics"][0];
    assert!(d["line"].as_u64().is_some_and(|l| l == 2 || l == 3) && d["col"].is_u64(), "{v}");

    let e = example("01_alu_8bit").expect("ejemplo");
    let bad_pcf = json!({ "source": e.verilog, "pcf": "set_io a[0] LED99", "device_id": "tiny256" });
    let (s, v) = post(&app, "/api/synthesize", bad_pcf).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(codes(&v).contains(&"PCF_UNKNOWN_PIN"), "{v}");

    for body in ["", "{", "[]", "{\"source\": 3}", "null"] {
        assert_eq!(post_text(&app, "/api/synthesize", body.into()).await.0, StatusCode::BAD_REQUEST, "{body}");
    }
    let (s, _) = post(&app, "/api/synthesize", json!({ "source": "x", "device_id": "virtex" })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    let (s, _) = post(&app, "/api/synthesize", json!({ "source": "x", "device_id": "edu1k", "session": "../x" })).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn latch_is_a_warning_with_position() {
    let app = fpga_server::api::router();
    let src = "module t(input g, d, output reg q);\n  always @* if (g) q = d;\nendmodule";
    let (s, v) = post(&app, "/api/synthesize", json!({ "source": src, "device_id": "tiny256" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let latch = v["diagnostics"].as_array().expect("lista").iter().find(|d| d["code"] == "LATCH").expect("aviso");
    assert_eq!(latch["severity"], json!("warning"));
    assert_eq!(latch["line"], json!(2));
}

#[tokio::test]
async fn cpu_overflows_tiny_and_keeps_previous_design() {
    let app = fpga_server::api::router();
    assert_eq!(synth(&app, "01_alu_8bit", "tiny256").await.0, StatusCode::OK);
    for id in ["05_mini_mips32", "06_mini_arm32"] {
        let (s, v) = synth(&app, id, "tiny256").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(codes(&v).contains(&"RESOURCE_OVERFLOW"), "{v}");
        let u = v["utilization"].as_array().expect("uso");
        assert!(u.iter().any(|r| r["kind"] == "LUT4" && r["overflow"] == json!(true)));
    }
    let (_, v) = get(&app, "/api/report").await;
    assert_eq!(v["name"], json!("alu_8bit"));
}

#[tokio::test]
async fn yosys_json_import() {
    let app = fpga_server::api::router();
    let json_src = include_str!("../../fpga-core/tests/fixtures/yosys/counter.ice40.json");
    let (s, v) = post(&app, "/api/synthesize", json!({ "source": json_src, "device_id": "tiny256" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert!(v["stats"]["dffs"].as_u64().is_some_and(|n| n > 0));
    assert_eq!(post(&app, "/api/sim/step", json!({ "cycles": 5 })).await.0, StatusCode::OK);
}

#[tokio::test]
async fn programs_run_on_the_synthesized_cpus() {
    let app = fpga_server::api::router();
    for p in programs() {
        let (id, mode) = match p.id.split('_').next() {
            Some("mips") => ("05_mini_mips32", "mips"),
            Some("rv32i") => ("10_mini_rv32i", "rv32i"),
            _ => ("06_mini_arm32", "arm"),
        };
        assert_eq!(synth(&app, id, "edu1k").await.0, StatusCode::OK);
        let (s, v) = post(&app, "/api/bram/load", json!({ "memory": "imem", "mode": mode, "source": p.source })).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert!(v["words"].as_array().is_some_and(|w| w.len() > 4 && w[0]["asm"].is_string()));
        assert_eq!(v["state"]["cycle"], json!(0));
        let body = json!({ "cycles": p.max_cycles, "samples": 32, "bram": "dmem" });
        let (s, v) = post(&app, "/api/sim/step", body).await;
        assert_eq!(s, StatusCode::OK, "{v}");
        assert_eq!(v["cycles_run"], json!(p.max_cycles));
        assert_eq!(v["board"]["seg_value"], json!(p.expected_output), "{}", p.id);
        assert_eq!(v["board"]["leds"], json!(p.expected_output), "{}", p.id);
        assert_eq!(v["waves"]["cycles"].as_array().map(Vec::len), Some(32));
        assert_eq!(v["memory"]["name"], json!("dmem"));
        assert!(v["softcore"]["asm"].is_string());
        assert!(v["memory"]["asm"].is_null());
        let (_, imem) = get(&app, "/api/sim/state?bram=imem").await;
        assert_eq!(imem["memory"]["asm"].as_array().map(Vec::len), Some(256));

        let (_, v) = post(&app, "/api/sim/reset", json!({})).await;
        assert_eq!((&v["cycle"], &v["board"]["leds"]), (&json!(0), &json!(0)));
    }
    let bad = [
        json!({ "memory": "imem", "mode": "arm", "source": "MOV r0, #1\nFOO r1" }),
        json!({ "memory": "imem", "mode": "arm", "source": "LDR r0, [r1" }),
        json!({ "memory": "imem", "mode": "hex", "source": "xyz" }),
        json!({ "memory": "nada", "mode": "hex", "source": "0" }),
        json!({ "memory": "imem", "mode": "z80", "source": "nop" }),
        json!({ "memory": "imem", "mode": "arm", "source": "NOP\n".repeat(300) }),
    ];
    for b in bad {
        let (s, v) = post(&app, "/api/bram/load", b).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    }
}

/// Ni un programa vacío borra la memoria ni una palabra demasiado ancha se recorta en silencio.
#[tokio::test]
async fn bram_load_never_loses_data() {
    let app = fpga_server::api::router();
    let (s, v) = synth(&app, "04_bram_counter_rom", "tiny256").await;
    assert_eq!((s, &v["memories"][0]["width"]), (StatusCode::OK, &json!(16)), "{v}");
    let contents = || async { get(&app, "/api/sim/state?bram=tabla").await.1["memory"]["words"].clone() };
    let before = contents().await;
    assert_ne!(before[1], json!("0000"));

    let load =
        |source: &str| post(&app, "/api/bram/load", json!({ "memory": "tabla", "mode": "hex", "source": source }));
    for empty in ["", " \n\n", "// una palabra por línea\n# nada\n"] {
        let (s, v) = load(empty).await;
        assert_eq!((s, codes(&v)), (StatusCode::BAD_REQUEST, vec!["ASM_EMPTY"]), "{v}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains("vacío")), "{v}");
    }
    let (s, v) = load("0001 FFFF\n// tres\n0002 0x2008000A\n10000").await;
    assert_eq!((s, codes(&v)), (StatusCode::BAD_REQUEST, vec!["ASM_WIDTH"; 2]), "{v}");
    let places: Vec<_> = (0..2).map(|i| (&v["diagnostics"][i]["line"], &v["diagnostics"][i]["col"])).collect();
    assert_eq!(places, [(&json!(3), &json!(6)), (&json!(4), &json!(1))]);
    assert!(v["error"].as_str().is_some_and(|e| e.contains("0x2008000A") && e.contains("16 bits")), "{v}");
    assert_eq!(contents().await, before);

    // Lo que cabe se carga y se devuelve con el ancho de la memoria.
    let (s, v) = load("0x0000FFFF a").await;
    assert_eq!((s, &v["words"][0]["hex"], &v["words"][1]["hex"]), (StatusCode::OK, &json!("ffff"), &json!("000a")));
    assert_eq!(contents().await[1], json!("000a"));

    // El hexadecimal cargado en la memoria de un procesador vuelve desensamblado.
    assert_eq!(synth(&app, "05_mini_mips32", "edu1k").await.0, StatusCode::OK);
    let (s, v) = post(&app, "/api/bram/load", json!({ "memory": "imem", "mode": "hex", "source": "08000000" })).await;
    assert_eq!((s, &v["words"][0]["asm"]), (StatusCode::OK, &json!("j 0x00000000")), "{v}");

    // En ensamblador, un fichero con solo comentarios tampoco es un programa.
    let (s, v) = post(&app, "/api/bram/load", json!({ "memory": "imem", "mode": "mips", "source": "# fin\n" })).await;
    assert_eq!((s, codes(&v)), (StatusCode::BAD_REQUEST, vec!["ASM_EMPTY"]), "{v}");
}

#[tokio::test]
async fn inputs_step_and_vcd() {
    let app = fpga_server::api::router();
    // Sin diseño todavía: estado explícito, no un error interno.
    assert_eq!(get(&app, "/api/sim/state").await.0, StatusCode::CONFLICT);
    assert_eq!(post(&app, "/api/sim/step", json!({})).await.0, StatusCode::CONFLICT);

    assert_eq!(synth(&app, "01_alu_8bit", "tiny256").await.0, StatusCode::OK);
    let (s, v) = post(&app, "/api/sim/inputs", json!({ "switches": 0x0503, "buttons": 0 })).await;
    assert_eq!((s, &v["board"]["switches"]), (StatusCode::OK, &json!(0x0503)));
    assert_eq!(v["board"]["seg_value"].as_u64().map(|x| x & 0xFF), Some(8));
    for body in [json!({ "buttons": 32 }), json!({ "switches": 70000 }), json!({ "switches": -1 })] {
        assert_eq!(post(&app, "/api/sim/inputs", body).await.0, StatusCode::BAD_REQUEST);
    }
    for cycles in [json!(0), json!(100_001), json!(-3), json!("x")] {
        let (s, _) = post(&app, "/api/sim/step", json!({ "cycles": cycles })).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{cycles}");
    }
    let (s, v) = post(&app, "/api/sim/step", json!({ "cycles": 10 })).await;
    assert_eq!((s, &v["cycle"]), (StatusCode::OK, &json!(10)));

    let (s, kind, vcd) = raw(&app, Request::get("/api/sim/vcd").body(Body::empty()).expect("petición")).await;
    assert_eq!(s, StatusCode::OK);
    assert!(kind.starts_with("text/x-vcd"));
    assert!(vcd.contains("$enddefinitions $end") && vcd.contains("$dumpvars"));
}

#[tokio::test]
async fn sessions_are_isolated() {
    let app = fpga_server::api::router();
    let e = example("02_traffic_fsm").expect("ejemplo");
    for s in ["a", "b"] {
        let body = json!({ "source": e.verilog, "pcf": e.pcf, "device_id": "edu1k", "session": s });
        assert_eq!(post(&app, "/api/synthesize", body).await.0, StatusCode::OK);
    }
    post(&app, "/api/sim/step", json!({ "cycles": 7, "session": "a" })).await;
    assert_eq!(get(&app, "/api/sim/state?session=a").await.1["cycle"], json!(7));
    assert_eq!(get(&app, "/api/sim/state?session=b").await.1["cycle"], json!(0));
}

/// La interfaz compara estos identificadores para no pintar el estado de un diseño sobre el plano de otro.
#[tokio::test]
async fn every_state_names_its_design() {
    let app = fpga_server::api::router();
    let e = example("05_mini_mips32").expect("ejemplo");
    let body = json!({ "source": e.verilog, "pcf": e.pcf, "device_id": "edu1k", "tag": "huella-1" });
    let (s, first) = post(&app, "/api/synthesize", body.clone()).await;
    assert_eq!((s, &first["tag"]), (StatusCode::OK, &json!("huella-1")), "{first}");
    assert!(first["design"].is_u64());

    let load = json!({ "memory": "imem", "mode": "hex", "source": "0" });
    let states = [
        get(&app, "/api/sim/state").await.1,
        post(&app, "/api/sim/inputs", json!({ "switches": 1 })).await.1,
        post(&app, "/api/sim/step", json!({ "cycles": 2 })).await.1,
        post(&app, "/api/sim/reset", json!({})).await.1,
        post(&app, "/api/bram/load", load).await.1["state"].clone(),
    ];
    for v in states {
        assert_eq!(v["design"], first["design"], "{v}");
    }

    // Repetir la misma síntesis es otro diseño: la placa ha vuelto a empezar.
    let (_, second) = post(&app, "/api/synthesize", body).await;
    assert_ne!(second["design"], first["design"]);
    let (_, report) = get(&app, "/api/report").await;
    assert_eq!((&report["design"], &report["tag"]), (&second["design"], &json!("huella-1")));
    assert_eq!(get(&app, "/api/sim/state").await.1["design"], second["design"]);

    // Sin huella no se inventa ninguna, y una enorme se recorta.
    assert!(synth(&app, "01_alu_8bit", "tiny256").await.1["tag"].is_null());
    let long = json!({ "source": e.verilog, "device_id": "edu1k", "tag": "x".repeat(100_000) });
    let (_, v) = post(&app, "/api/synthesize", long).await;
    assert!(v["tag"].as_str().is_some_and(|t| t.chars().count() <= 65));
}

/// El analizador necesita saber qué señales son relojes aunque solo alimenten una BRAM y se llamen de otra forma.
#[tokio::test]
async fn report_lists_the_board_clocks() {
    let app = fpga_server::api::router();
    let bram = "module b(input reloj_x, input [5:0] sw, output reg [7:0] led); reg [7:0] m[0:63];
        initial m[1] = 5; always @(posedge reloj_x) led <= m[sw]; endmodule";
    let pins = "set_io sw[5:0] SW[5:0]\nset_io led[7:0] LED[7:0]\n";
    let manual = "module c(input clk, input btn, output reg [3:0] n, output reg q);
        always @(posedge btn) n <= n + 1; always @(posedge clk) q <= ~q; endmodule";
    let comb = "module d(input clk, output o); assign o = clk; endmodule";
    let cases = [(bram, pins, json!(["reloj_x"])), (manual, "", json!(["clk"])), (comb, "", json!(["clk"]))];
    for (source, pcf, clocks) in cases {
        let (s, v) = post(&app, "/api/synthesize", json!({ "source": source, "pcf": pcf, "device_id": "edu1k" })).await;
        assert_eq!((s, &v["clocks"]), (StatusCode::OK, &clocks), "{v}");
    }
}

/// `\x[0] ` es un registro distinto del bit 0 de `x`, y un `n19` del usuario, de los que inventa la síntesis.
#[tokio::test]
async fn net_names_are_unique() {
    let app = fpga_server::api::router();
    let user: Vec<String> = (2..40).map(|i| format!("n{i}")).collect();
    let source = format!(
        "module t(input clk, input [1:0] sw, output [3:0] led, output [37:0] y);
         reg \\x[0] ; reg [1:0] x; reg {regs};
         always @(posedge clk) begin \\x[0] <= ~\\x[0] ; x <= x + sw; {{{chain}}} <= {{{chain}}} + 3; end
         assign led = {{\\x[0] , x, x[0] & ~\\x[0] }}; assign y = {{{chain}}}; endmodule",
        regs = user.join(", "),
        chain = user.join(", "),
    );
    let pcf = "set_io led[3:0] LED[3:0]\nset_io y[15:0] SEG_VAL[15:0]\n";
    let (s, v) = post(&app, "/api/synthesize", json!({ "source": source, "pcf": pcf, "device_id": "edu1k" })).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    let names = |cells: &str, field: &str| -> Vec<String> {
        let list = v["floorplan"][cells].as_array().expect("celdas");
        list.iter().map(|c| c[field].as_str().expect("nombre").to_string()).collect()
    };
    let regs = names("dffs", "q");
    for wanted in ["\\x[0]", "x[0]", "x[1]", "n19"] {
        assert_eq!(regs.iter().filter(|n| *n == wanted).count(), 1, "{wanted}: {regs:?}");
    }
    let mut all = [regs, names("luts", "output")].concat();
    let total = all.len();
    all.sort();
    all.dedup();
    assert_eq!(all.len(), total, "{all:?}");
}
