//! La línea de comandos como la usaría un alumno o un script.

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

const BLINK: &str = "module blink(input clk, output [3:0] led);\n reg [3:0] q; always @(posedge clk) q <= q + 1;\n assign led = q;\nendmodule\n";

/// Directorio temporal propio de cada prueba.
struct Dir(PathBuf);

impl Dir {
    fn new(name: &str) -> Self {
        let d = std::env::temp_dir().join(format!("fpga-studio-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).expect("directorio temporal");
        Dir(d)
    }
    fn file(&self, name: &str, content: impl AsRef<[u8]>) -> String {
        std::fs::write(self.0.join(name), content).expect("escribir");
        self.path(name)
    }
    fn path(&self, name: &str) -> String {
        self.0.join(name).to_str().expect("ruta UTF-8").to_string()
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn command(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_fpga-studio"));
    c.args(args).stdin(Stdio::null());
    c
}

fn run(args: &[&str]) -> (Option<i32>, String, String) {
    let Output { status, stdout, stderr } = command(args).output().expect("ejecutar");
    let text = |b: Vec<u8>| String::from_utf8(b).expect("utf-8");
    (status.code(), text(stdout), text(stderr))
}

/// Con `--json` la salida estándar es siempre un objeto JSON y no hay nada en la de error.
fn json(args: &[&str]) -> (Option<i32>, Value) {
    let (code, out, err) = run(args);
    assert_eq!(err, "", "{args:?}");
    (code, serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: {e}\n{out}")))
}

#[test]
fn errors_have_exit_codes_and_valid_json() {
    let d = Dir::new("errores");
    let ok = d.file("ok.v", BLINK);
    let bad = d.file("bad.v", "module m(input a);\n assign = ;\nendmodule");
    let binary = d.file("bin.v", [0u8, 159, 146, 150]);
    let (missing, dir) = (d.path("no.v"), d.0.to_str().expect("ruta").to_string());
    let vcd = d.path("no/x.vcd");

    assert_eq!(json(&["synth", &ok, "--json"]).0, Some(0));
    assert_eq!(json(&["sim", &ok, "--cycles", "5", "--json"]).0, Some(0));
    for (args, code, text) in [
        (vec!["synth", &bad, "--json"], 1, "síntesis"),
        (vec!["synth", &missing, "--json"], 1, "no existe"),
        (vec!["synth", &dir, "--json"], 1, "es un directorio"),
        (vec!["synth", &binary, "--json"], 1, "no es un archivo de texto"),
        (vec!["synth", &ok, "--pcf", &missing, "--json"], 1, "no existe"),
        (vec!["sim", &ok, "--vcd", &vcd, "--json"], 1, "no se puede escribir"),
        (vec!["sim", &ok, "--buttons", "32", "--json"], 1, "5 bits"),
        (vec!["synth", &ok, "--device", "x", "--json"], 2, "tiny256"),
        (vec!["synth", "--json"], 2, "falta"),
        (vec!["sim", &ok, "--cycles", "-5", "--json"], 2, "desconocido"),
    ] {
        let (got, v) = json(&args);
        assert_eq!((got, &v["ok"]), (Some(code), &Value::Bool(false)), "{args:?}");
        assert!(v["error"].as_str().is_some_and(|e| e.contains(text)), "{args:?}: {v}");
        assert!(v["diagnostics"].is_array(), "{args:?}: {v}");
    }
    let (code, out, err) = run(&["synth", &bad]);
    assert_eq!((code, out.as_str()), (Some(1), ""));
    assert!(err.contains("2:9") && err.contains("error:"), "{err}");
    assert_eq!(run(&["orden-rara"]).0, Some(2));
    assert_eq!(run(&["--version"]).0, Some(0));
}

#[test]
fn windows_encodings_are_read() {
    let d = Dir::new("windows");
    let text = format!("// contador del año\n{BLINK}").replace('\n', "\r\n");
    let utf16: Vec<u8> = [0xff, 0xfe].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
    let latin1: Vec<u8> = text.chars().map(|c| c as u8).collect();
    let want = run(&["synth", &d.file("lf.v", BLINK)]).1;
    let bom = format!("\u{feff}{text}");
    for (name, bytes) in [("crlf.v", text.as_bytes()), ("bom.v", bom.as_bytes()), ("u16.v", &utf16), ("l1.v", &latin1)]
    {
        assert_eq!(run(&["synth", &d.file(name, bytes)]).1, want, "{name}");
    }
}

/// `fpga-studio synth x.v | head -1`: el lector se va antes de tiempo.
#[test]
fn closed_pipes_do_not_panic() {
    let d = Dir::new("tubo");
    let (ok, bad) = (d.file("ok.v", BLINK), d.file("bad.v", "module"));
    for (args, code) in [
        (vec!["synth", &ok, "--json"], 0),
        (vec!["sim", &ok], 0),
        (vec!["synth", &bad, "--json"], 1),
        (vec!["synth", &bad], 1),
    ] {
        let mut child = command(&args).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().expect("ejecutar");
        drop((child.stdout.take(), child.stderr.take()));
        assert_eq!(child.wait().expect("terminar").code(), Some(code), "{args:?}");
    }
}

#[test]
fn busy_port_is_reported() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").expect("puerto");
    let port = taken.local_addr().expect("dirección").port().to_string();
    let (code, _, err) = run(&["serve", "--host", "127.0.0.1", "--port", &port]);
    assert_eq!(code, Some(1));
    assert!(err.contains("ya está en uso"), "{err}");
}

/// `grade` distingue aprobar (0), suspender (1) y no poder evaluar (2).
#[test]
fn grading_from_the_command_line() {
    use fpga_core::{examples::example, grader::presets};
    let d = Dir::new("grade");
    for p in presets() {
        let e = example(p.example).expect("ejemplo");
        let (v, pcf) = (d.file("d.v", e.verilog), d.file("d.pcf", e.pcf));
        let suite = format!("preset:{}", p.id);
        let (code, out, _) = run(&["grade", &v, "--suite", &suite]);
        assert!(code == Some(0) && out.contains("APROBADO"), "{out}");
        let from_file = d.file("suite.json", p.json);
        let (code, r) = json(&["grade", &v, "--suite", &from_file, "--pcf", &pcf, "--no-dsp", "--no-carry", "--json"]);
        assert_eq!((code, &r["approved"], &r["score"]), (Some(0), &Value::Bool(true), &r["max_score"]));
    }
    let alu = example("01_alu_8bit").expect("ejemplo").verilog;
    let wrong = d.file("mal.v", alu.replace("a & b", "a"));
    let (code, out, _) = run(&["grade", &wrong, "--suite", "preset:alu"]);
    assert!(code == Some(1) && out.contains("NO SUPERADO") && out.contains("expect_led esperaba"), "{out}");
    assert_eq!(json(&["grade", &wrong, "--suite", "preset:alu", "--json"]).0, Some(1));

    let (good, broken) = (d.file("alu.v", alu), d.file("roto.v", "module x("));
    let bad_suite = d.file("mala.json", "{ \"tests\": 1 }");
    for args in [
        vec!["grade", &broken, "--suite", "preset:alu"],
        vec!["grade", &good, "--suite", "preset:nada"],
        vec!["grade", &good, "--suite", &bad_suite],
        vec!["grade", &good, "--suite", "/no/existe.json"],
        vec!["grade", &good],
        vec!["grade", &good, "--suite", "preset:alu", "--device", "x"],
        vec!["grade", "/no/existe.v", "--suite", "preset:alu"],
    ] {
        assert_eq!(run(&args).0, Some(2), "{args:?}");
        assert_eq!(json(&[args, vec!["--json"]].concat()).0, Some(2));
    }
}

#[test]
fn technology_options_reach_the_flow() {
    let d = Dir::new("tech");
    let mac = d.file("m.v", "module m(input clk, input [7:0] a, input [7:0] b, output reg [15:0] p);\n always @(posedge clk) p <= a * b;\nendmodule\n");
    let luts = |extra: &[&str]| {
        let (code, v) = json(&[&["synth", &mac, "--json"], extra].concat());
        assert_eq!(code, Some(0));
        v["stats"]["luts"].as_u64().expect("LUT")
    };
    assert!(luts(&[]) == 0 && luts(&["--no-dsp"]) > 50);
    assert!(luts(&["--no-dsp"]) < luts(&["--no-dsp", "--no-carry"]));
    let (_, text, _) = run(&["synth", &mac, "--target-mhz", "900"]);
    assert!(text.contains("TIMING VIOLATION a 900 MHz"), "{text}");
    for bad in ["0", "-3", "NaN", "inf", "x"] {
        assert_eq!(run(&["synth", &mac, &format!("--target-mhz={bad}")]).0, Some(2), "{bad}");
    }
}
