"""Reduce los JSON: quita cajas negras no usadas, atributos src y direcciones de puerto redundantes."""
import json, sys, pathlib
src, dst = map(pathlib.Path, sys.argv[1:])
for f in sorted(src.glob("*.json")):
    j = json.loads(f.read_text())
    used = {c["type"] for m in j["modules"].values() for c in m["cells"].values()}
    j["modules"] = {k: m for k, m in j["modules"].items()
                    if k in used or not m["attributes"].keys() & {"blackbox", "whitebox"}}
    for m in j["modules"].values():
        m["attributes"].pop("src", None)
        if m["attributes"].keys() & {"blackbox", "whitebox"}:
            m["netnames"] = {}
        for c in m["cells"].values():
            c["attributes"].pop("src", None)
            c.pop("port_directions", None)
            c.pop("hide_name", None)
            if not c["attributes"]:
                del c["attributes"]
        m["netnames"] = {k: n for k, n in m["netnames"].items() if not n["hide_name"] or "init" in n["attributes"]}
        for n in m["netnames"].values():
            n["attributes"].pop("src", None)
    (dst / f.name).write_text(json.dumps(j, separators=(",", ":")) + "\n")
