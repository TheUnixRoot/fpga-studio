# STATE · fpga-studio

Leer este fichero al empezar cualquier sesión y continuar desde el primer hito sin marcar.

## Hitos
- [x] H0 · Esqueleto del workspace + contratos del núcleo
- [x] H1 · Verilog, síntesis a LUT4/DFF/BRAM, importador Yosys, invariante de oro
- [x] H2 · Chips, P&R, STA, VCD
- [x] H3 · Placa, soft-cores, ensamblador, ejemplos
- [x] H4 · Servidor axum + API + CLI
- [ ] H5 · Interfaz web
- [ ] H6 · Docker, Windows, CI
- [ ] H7 · Revisión adversarial, verificación, README, DONE.flag

## Decisiones técnicas
1. **IR en capas**: `verilog` → `design::Design` (RTL elaborado, jerarquía plana, anchos explícitos) →
   `synth` (ejecución simbólica) → `logic::LogicDesign` (AIG a nivel de bit con cables diferidos) →
   `techmap` (cortes con prioridad K=4) → `netlist::Netlist`.
   `BehavioralSim` interpreta `Design` directamente; `GateSim` solo ve la `Netlist`: son independientes.
2. **2 estados**: sin `x`/`z`; lo no inicializado vale 0 (como la configuración de una iCE40).
3. **BRAM**: bloque físico de 8 Kbit (256x32 … 8192x1), 2 lecturas + 1 escritura síncrona. Lectura
   asíncrona permitida (imprescindible para CPU monociclo) o registrada (`q <= mem[a]` se absorbe).
4. **Latches**: aviso `LATCH` y se implementan como lazo LUT realimentado (`Lut4.latch`), como en silicio.
   Los bucles combinacionales reales son error `COMB_LOOP`, detectados bit a bit.
5. **Relojes**: cualquier net puede ser reloj; los simuladores detectan flancos de subida reales.
6. **Mapeo**: objetivo `Speed` (profundidad óptima) por defecto; si no cabe en el chip se reintenta con `Area`.
7. `iverilog`/`yosys` se han usado solo como oráculo externo durante el desarrollo; no son dependencia.
8. **Banco de trabajo** (`workbench.rs`): diseño compilado + `GateSim` + placa + captura; lo comparten CLI y servidor.
9. **Sesiones HTTP**: cada pestaña usa un `session` propio (máx. 32, LRU). `/api/report` permite recuperar el
   último informe al recargar la página.
10. `resolve` propaga constantes sobre todo el diseño antes de podar, y detecta bucles también en lógica sin usar.
