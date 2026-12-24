# Netlists reales de Yosys

Generadas con Yosys 0.33 a partir de los `.v` de esta carpeta (`<d>` es el nombre del diseño y del módulo top)
y reducidas con `python3 strip.py <entrada> <salida>` (quita cajas negras sin usar, atributos `src`,
nombres ocultos y direcciones de puerto).

| Fichero | Orden (`yosys -p "read_verilog <d>.v; ..."`) |
|---|---|
| `<d>.ice40.json` | `synth_ice40 -top <d> -json <d>.ice40.json` |
| `<d>.lut4.json` | `synth -top <d> -lut 4; write_json <d>.lut4.json` |
| `<d>.word.json` | `hierarchy -top <d>; proc; opt; memory -nomap; opt_clean; write_json <d>.word.json` |
| `<d>.gates.json` | `synth -top <d>; abc -g simple; opt_clean; write_json <d>.gates.json` |
| `mac.ice40.json` | `synth_ice40 -dsp -top mac -json mac.ice40.json` |
| `ram.collect.json` | `hierarchy -top ram; proc; opt; memory_collect; opt_clean; write_json ram.collect.json` |

`mac` lo usa `tests/dedicated.rs`, que lo compara con la simulación de `mac.v`. Las demás pruebas
(`src/yosys/tests.rs`) importan cada JSON, lo mapean a LUT4/DFF/BRAM y comparan la simulación con
un modelo de referencia en Rust; no necesitan Yosys instalado.
