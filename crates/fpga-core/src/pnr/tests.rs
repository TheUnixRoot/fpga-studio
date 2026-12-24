use super::testgen::{Gen, Shape};
use super::*;
use crate::device::{device, TileKind};
use crate::netlist::{Lut4, NET0};
use crate::sta::analyze;
use std::collections::{HashMap, HashSet};

fn dev(id: &str) -> &'static Device {
    device(id).expect("chip conocido")
}

/// Netlist que llena todas las LUT, DFF, BRAM y pads del chip.
fn full(d: &Device, window: usize) -> Netlist {
    let s = Shape { luts: d.lut4, dffs: d.dff, brams: d.bram, inputs: d.io / 2 - 1, outputs: d.io / 2, window };
    Gen::random(7, s)
}

/// Verifica el resultado sin usar nada del emplazador ni del rutador.
fn check(nl: &Netlist, d: &Device, r: &PnrResult) {
    // Emplazamiento legal y sin solapes.
    for bels in [&r.luts, &r.dffs] {
        let uniq: HashSet<_> = bels.iter().map(|b| (b.x, b.y, b.slot)).collect();
        assert_eq!(uniq.len(), bels.len());
        assert!(bels.iter().all(|b| b.slot < 4 && d.tile_kind(b.x, b.y) == Some(TileKind::Clb)));
    }
    assert_eq!((r.luts.len(), r.dffs.len(), r.brams.len()), (nl.luts.len(), nl.dffs.len(), nl.brams.len()));
    assert_eq!(r.brams.iter().map(|b| b.site).collect::<HashSet<_>>().len(), nl.brams.len());
    assert!(r.brams.iter().all(|b| (d.bram_sites[b.site].x, d.bram_sites[b.site].y) == (b.x, b.y)));
    assert_eq!(r.ios.len(), nl.io_count());
    assert_eq!(r.ios.iter().map(|b| b.pad).collect::<HashSet<_>>().len(), nl.io_count());
    for io in &r.ios {
        let p = d.pads[io.pad];
        assert_eq!((p.x, p.y, p.slot), (io.x, io.y, io.slot));
        assert_eq!(nl.ports[io.port].nets[io.bit], io.net);
    }

    // Tiles que cada net debe alcanzar.
    let drivers = nl.drivers().expect("válida");
    let map = PinMap::new(nl);
    let at = |p| r.locate(p).map(|(x, y, _)| (x, y)).expect("emplazado");
    let mut want: HashMap<NetId, HashSet<(u16, u16)>> = HashMap::new();
    for_each_pin(nl, |n, pin, _| {
        if !r.is_global(n) {
            want.entry(n).or_default().insert(at(pin));
        }
    });
    assert_eq!(want.len(), r.routes.len());
    assert!(r.routes.windows(2).all(|w| w[0].net < w[1].net));
    let mut usage: HashMap<Segment, u16> = HashMap::new();
    for route in &r.routes {
        let source = drivers[route.net as usize].and_then(|x| map.driver(nl, x)).map(at);
        assert_eq!(source, Some(route.source));
        let mut depth = HashMap::from([(route.source, 0u32)]);
        for &(a, b) in &route.segments {
            assert_eq!(a.0.abs_diff(b.0) + a.1.abs_diff(b.1), 1, "segmento no unitario");
            let k = depth[&a];
            assert!(depth.insert(b, k + 1).is_none(), "el árbol se cruza consigo mismo");
            *usage.entry((a.min(b), a.max(b))).or_default() += 1;
        }
        assert_eq!(route.sinks.iter().map(|s| (s.x, s.y)).collect::<HashSet<_>>(), want[&route.net]);
        for s in &route.sinks {
            assert_eq!(depth.get(&(s.x, s.y)), Some(&s.hops));
            assert_eq!(r.hops(route.net, s.x, s.y), Some(s.hops));
            let path = r.path_to(route.net, s.x, s.y);
            assert_eq!(path.len(), s.hops as usize);
            assert!(path.windows(2).all(|w| w[0].1 == w[1].0));
            assert!(path.is_empty() || (path[0].0, path[path.len() - 1].1) == (route.source, (s.x, s.y)));
        }
    }

    // Las matrices de congestión coinciden con los segmentos y respetan la capacidad.
    let mut peak = 0;
    for (y, row) in r.congestion.horizontal.iter().enumerate() {
        for (x, &u) in row.iter().enumerate() {
            let (x, y) = (x as u16, y as u16);
            assert_eq!(u, usage.remove(&((x, y), (x + 1, y))).unwrap_or(0));
            peak = peak.max(u);
        }
    }
    for (y, row) in r.congestion.vertical.iter().enumerate() {
        for (x, &u) in row.iter().enumerate() {
            let (x, y) = (x as u16, y as u16);
            assert_eq!(u, usage.remove(&((x, y), (x, y + 1))).unwrap_or(0));
            peak = peak.max(u);
        }
    }
    assert!(usage.is_empty() && peak <= d.channel_capacity);
    assert_eq!(r.congestion.max_percent, 100.0 * f64::from(peak) / f64::from(d.channel_capacity));
    assert_eq!(r.wirelength, r.routes.iter().map(|x| x.segments.len()).sum::<usize>());
}

fn run(nl: &Netlist, d: &Device) -> PnrResult {
    let r = place_and_route(nl, d).expect("cabe y se ruta");
    check(nl, d, &r);
    r
}

#[test]
fn random_netlists_are_legal_and_connected() {
    for seed in 0..24u64 {
        let k = seed as usize;
        let s = Shape {
            luts: 5 + 9 * k,
            dffs: 230 - 9 * k,
            brams: k % 3,
            inputs: 1 + k,
            outputs: 1 + k % 20,
            window: 3 + 40 * (k % 4),
        };
        run(&Gen::random(seed, s), dev("tiny256"));
    }
    let s = Shape { luts: 300, dffs: 700, brams: 5, inputs: 20, outputs: 40, window: 60 };
    run(&Gen::random(99, s), dev("edu1k"));
}

#[test]
fn same_input_same_result() {
    let s = Shape { luts: 200, dffs: 150, brams: 2, inputs: 10, outputs: 10, window: 40 };
    let nl = Gen::random(3, s);
    let (a, b) = (run(&nl, dev("Tiny-256")), run(&nl, dev("Tiny-256")));
    assert_eq!(a, b);
    assert!(serde_json::to_string(&a).expect("serializa").contains("\"global_nets\""));
}

#[test]
fn full_devices_place_and_route() {
    for id in ["tiny256", "edu1k", "lab4k"] {
        let d = dev(id);
        let r = run(&full(d, 200), d);
        assert!(r.utilization.resources.iter().all(|u| u.used == u.available && !u.overflow));
    }
}

#[test]
fn full_devices_route_without_any_locality() {
    for id in ["tiny256", "edu1k"] {
        run(&full(dev(id), usize::MAX), dev(id));
    }
}

#[test]
fn annealing_shortens_wires() {
    let d = dev("edu1k");
    let r = run(&full(d, 100), d);
    assert!(r.hpwl_final < r.hpwl_initial, "{} -> {}", r.hpwl_initial, r.hpwl_final);
}

#[test]
fn overflow_is_explained_and_suggests_a_chip() {
    let s = Shape { luts: 612, dffs: 10, brams: 3, inputs: 4, outputs: 4, window: 30 };
    let nl = Gen::random(1, s);
    let e = place_and_route(&nl, dev("tiny256")).expect_err("no cabe");
    let text = e.to_string();
    assert_eq!(
        text,
        "El diseño no cabe en Tiny-256: LUT4 612/256 (239 %), BRAM 3/2 (150 %). Prueba con el chip Edu-1K"
    );
    let diag = e.to_diagnostic();
    assert_eq!((diag.code.as_str(), diag.stage), ("RESOURCE_OVERFLOW", Stage::Pnr));

    let mut g = Gen::new(1);
    let x = g.input("x", 200);
    g.output("y", &x[..1]);
    let e = check_capacity(&g.nl, dev("lab4k")).expect_err("no cabe");
    assert_eq!(e.suggestion, None);
    assert!(e.to_string().contains("E/S 201/128 (157 %)"), "{e}");
    assert!(utilization(&g.nl, dev("lab4k")).resources[3].overflow);
}

#[test]
fn saturated_channels_are_reported() {
    let d = Device { channel_capacity: 1, ..dev("tiny256").clone() };
    let e = place_and_route(&full(&d, 100), &d).expect_err("una sola pista no basta");
    assert!(matches!(e, PnrError::Unroutable { congested_channels: 1.., max_usage: 2.., capacity: 1, .. }), "{e}");
    assert_eq!(e.to_diagnostic().code, "UNROUTABLE");
}

#[test]
fn degenerate_netlists() {
    let d = dev("tiny256");
    let r = run(&Netlist::default(), d);
    assert_eq!((r.wirelength, r.hpwl_final, r.global_nets.len()), (0, 0, 0));

    // Paso directo, salida constante, entrada sin usar y sin reloj.
    let mut g = Gen::new(1);
    let a = g.input("a", 2);
    g.output("y", &[a[0], NET1, a[0]]);
    let r = run(&g.nl, d);
    assert_eq!(r.global_nets, [NET1]);
    assert_eq!(r.routes.len(), 1);
}

#[test]
fn invalid_netlists_are_rejected() {
    let mut g = Gen::new(1);
    let a = g.input("a", 1)[0];
    let (x, y) = (g.net(), g.net());
    g.output("y", &[y]);
    let lut = |inputs, output| Lut4 { inputs, truth_table: 0x8888, output, latch: false };
    g.nl.luts.push(lut([a, x, NET0, NET0], y));
    let e = place_and_route(&g.nl, dev("tiny256")).expect_err("x no tiene controlador");
    assert!(matches!(e, PnrError::InvalidNetlist(_)));
    g.nl.luts.push(lut([y, a, NET0, NET0], x));
    let e = place_and_route(&g.nl, dev("tiny256")).expect_err("bucle combinacional");
    assert!(e.to_string().contains("bucle"), "{e}");
}

#[test]
fn luts_share_the_slot_of_their_register() {
    let mut g = Gen::new(1);
    let clk = g.input("clk", 1)[0];
    let mut q = g.input("d", 1)[0];
    for _ in 0..40 {
        let x = g.lut(&[q]);
        q = g.dff(clk, x);
    }
    g.output("q", &[q]);
    let r = run(&g.nl, dev("tiny256"));
    assert_eq!(r.luts, r.dffs);
    assert_eq!(r.global_nets, [clk]);
}

#[test]
fn hostile_control_nets_still_route() {
    let d = dev("edu1k");
    let mut nl = full(d, usize::MAX);
    let mut g = Gen::new(9);
    for i in 0..nl.dffs.len() {
        nl.dffs[i].rst = Some(nl.luts[g.below(nl.luts.len())].output);
        nl.dffs[i].clk = nl.luts[g.below(nl.luts.len())].output;
    }
    run(&nl, d);
}

#[test]
#[ignore = "medición manual: cargo test --release -p fpga-core pnr_timings -- --ignored --nocapture"]
fn pnr_timings() {
    for (what, window) in [("cadenas largas", 30), ("local", 200), ("sin localidad", usize::MAX)] {
        for id in ["tiny256", "edu1k", "lab4k"] {
            let (d, start) = (dev(id), std::time::Instant::now());
            let nl = full(d, window);
            let r = place_and_route(&nl, d).expect("se ruta");
            let elapsed = start.elapsed();
            let t = analyze(&nl, d, &r).expect("STA");
            println!(
                "{id:8} {what:15} {elapsed:8.1?} hpwl {}→{} cable {} iter {} congestión {:.0}/{:.0} % crítico {:.2} ns",
                r.hpwl_initial,
                r.hpwl_final,
                r.wirelength,
                r.route_iterations,
                r.congestion.max_percent,
                r.congestion.avg_percent,
                t.critical_path_ns
            );
        }
    }
}
