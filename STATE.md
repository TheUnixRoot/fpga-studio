# STATE · fpga-studio

Leer este fichero al empezar cualquier sesión y continuar desde el primer hito sin marcar.

## Hitos
- [x] H0 · Esqueleto del workspace + contratos del núcleo
- [x] H1 · Verilog, síntesis a LUT4/DFF/BRAM, importador Yosys, invariante de oro
- [x] H2 · Chips, P&R, STA, VCD
- [x] H3 · Placa, soft-cores, ensamblador, ejemplos
- [x] H4 · Servidor axum + API + CLI
- [x] H5 · Interfaz web
- [x] H6 · Docker, Windows, CI
- [x] H7 · Revisión adversarial, verificación, README, DONE.flag

## Hitos v2.0 — Full Lab Edition
- [x] H8 · DSP, cadenas de acarreo, reloj objetivo/PLL, holgura setup/hold y CDC
- [x] H9 · Placa: pantalla VGA 64×64 y UART 8N1
- [x] H10 · Ejemplos 07–10 y Mini-RV32I en el ensamblador
- [x] H11 · Evaluador (`grader.rs`, `fpga-studio grade`), ráfagas y API v2
- [x] H12 · Interfaz web v2
- [x] H13 · Revisión adversarial v2, verificación, README, DONE_V2.flag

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
9. **Sesiones HTTP**: cada pestaña usa un `session` propio (máx. 128 o ~384 MB, LRU). `/api/report` permite recuperar el
   último informe al recargar la página.
10. `resolve` propaga constantes sobre todo el diseño antes de podar, y detecta bucles también en lógica sin usar.
11. **Memorias que no caben en una BRAM** (borradas en el reset, varias escrituras por flanco): si tienen como mucho
    2048 bits (`synth::MAX_REGISTER_MEMORY_BITS`; 8192 entre todas) se implementan con biestables y multiplexores, con
    la nota `MEM_AS_REGS`; si no, error `MULTI_WRITE`/`MEM_RESET`. Es una reescritura `Design` → `Design` interna de
    `synth` (`memregs.rs`): `BehavioralSim` ejecuta el diseño original, así que la equivalencia también la valida. Las
    palabras aparecen como señales `regs[i]`, no en el visor de memorias. Dos `always` sobre una memoria: siempre error.
    Escribir con `=` tiene la semántica del estándar: si el propio proceso lee después la palabra, `synth` adelanta el
    dato con un multiplexor y la memoria sigue en BRAM; si no la lee, equivale a `<=` (`elab/memorder.rs`). Mezclar `=` y
    `<=` sobre la misma memoria pide biestables (`MEM_MIXED` si no caben).
12. **División y resto**: `Div/Rem` (con y sin signo) en la IR y divisor de restauración combinacional en `synth`, con
    la nota `DIVISION`. Entre cero (`x` en Verilog): cociente todo unos y resto = dividendo. Entre una constante 0: error.
13. **Bancos de pruebas en el mismo fichero**: un módulo sin puertos y con `#`, `$tarea`, `forever` o `wait` se salta
    entero en el parser, con la nota `TESTBENCH`. Si hay varios módulos sin instanciar, el superior es el que reúne más.
14. **Mensajes para principiantes**: un error de sintaxis debe decir qué falta y dónde se abrió; las palabras de
    SystemVerilog, C o VHDL tienen consejo propio (`verilog/tests/students.rs`), igual que las instrucciones ausentes de
    los mini-procesadores y los `.pcf` de otros fabricantes.
15. **Identidad del diseño en la API**: `design` (turno de la síntesis) va en el informe y en cada respuesta de simulación;
    si no coincide, la interfaz pide el informe nuevo en vez de pintar datos de otro diseño. `tag` es una huella de la
    fuente que elige el cliente y se devuelve tal cual. `clocks` lista los relojes. Los nombres de net son únicos (`~2`).
16. **Interfaz**: una sesión por pestaña (también si se duplica); al resintetizar se conservan los mandos y se recarga el
    último programa si su memoria sigue existiendo. Los pines del ejemplo sin tocar se descartan, con aviso, si el
    Verilog ya no encaja con ellos; los editados por la persona nunca se cambian.
17. **`/api/bram/load`** rechaza programas vacíos (`ASM_EMPTY`) y palabras más anchas que la memoria (`ASM_WIDTH`) sin
    tocar su contenido. Límite conocido: no se pueden cargar memorias de más de 32 bits de ancho.
18. **Presupuesto de trabajo** único para todas las pasadas de `synth`; la cola de síntesis espera como mucho 60 s (503).

## Decisiones técnicas v2
19. **Compatibilidad**: las firmas de v1 (`flow::compile`, `synth::synthesize`, `sta::analyze`…) no cambian; las opciones
    nuevas entran por funciones `*_with`. `synth::*` sin opciones sigue siendo «solo LUT4»; `flow::compile`
    equivale a `compile_with(.., FlowOptions::LUT_ONLY)` y la API y la CLI usan `FlowOptions::default()` (DSP y acarreo).
20. **Acarreo como nodo del AIG**: `Node::Carry{p,di,ci}` (= `p ? ci : di`) y `Node::Sum{p,ci}`. Los crea
    `LogicNet::full_adder` si `carry` está activado, así que suma, resta, comparación, división, producto en LUT e
    importador de Yosys lo aprovechan sin código propio. `resolve` deshace las cadenas cortas y `techmap` extrae
    `Netlist::carries`: cada bit ocupa la LUT4 que calcula su `p` (estilo CARRY4), en columna y hacia abajo.
21. **DSP**: `LMul` en `LogicDesign`, igual que una memoria. `resolve` asigna los DSP del chip a los productos más caros y
    convierte el resto en LUT4. El uso de DSP va en `Utilization::dsp`, fuera de `resources`: nunca desborda.
22. **Cadenas que no caben** en columna: se parten en tramos de 16, 8 y 4 y, si aun así no caben, se compila sin ellas.
23. **CDC** (`sta/cdc.rs`): dominio = fuente del reloj tras buffers e inversores. Solo se acepta un DFF que captura
    un registro y alimenta únicamente a otro DFF de su dominio, con una LUT como mucho delante de cada uno (reset
    síncrono, habilitación, inversión). La fuente de un reloj cuenta como lanzada por su propio dominio.
24. **Evaluador** (`grader.rs`): solo JSON; se lee a mano para dar mensajes con prueba y paso y rechazar campos
    desconocidos. Cada prueba arranca de una placa recién configurada y puntúa todo o nada; aprobar exige además todas las
    restricciones. Topes por suite: 200 pruebas, 5000 pasos, 20 000 comprobaciones y 2 millones de ciclos. `device` y `pcf` de la suite valen si
    no se indican otros. En la CLI, no caber en el chip es suspender (1); no compilar, un error de uso (2).
25. **Periféricos en la API**: `vga_since` y `uart_since` (opcionales en `/api/sim/*`) dicen qué tiene ya el cliente; así
    la imagen solo viaja si ha cambiado. `vga_since` se compara con `revision` (escrituras + borrados).
    `run-burst` sin `vga_since` usa la marca `dirty` del servidor.
26. **Interfaz v2**: el evaluador trabaja con el código del editor, no con el último diseño sintetizado; los pines y el
    chip de la suite ceden solo ante los que haya escrito la persona. El modo turbo pide una ráfaga por fotograma y se
    detiene al salir de «Placa virtual». Un ciclo que retrocede significa placa reiniciada: se vacían pantalla y terminal.
27. **Medio ciclo** (`sta.rs`): cada lanzamiento y captura lleva su flanco `(fuente, bajada)`. Para los relojes con los dos
    flancos hay dos pasadas más por reloj; del noveno en adelante, una pareja común y pesimista. `critical_path_ns` es el retardo
    real y `half_cycle` avisa de que la Fmax sale del doble. Los relojes de fuentes distintas se analizan con el periodo completo.
28. **Reintentos de `compile_with`**: sin DSP si con ellos aparece un `COMB_LOOP` (`DSP_LOOP`) y sin acarreo si solo sobran
    LUT4 (`CARRY_OFF`). Si el reintento falla por otra causa, ese es el error que se muestra. Al desbordar, `suggested_device`
    prueba lo mismo que haría `compile_with` en cada chip, y solo resintetiza si puede cambiar el resultado.
29. **Evaluaciones en el servidor**: grupo de trabajo propio. Si se agotan los 40 s o el cliente se va, 503 y nunca una
    nota; a partir de 12 s, una evaluación deja su hueco si otra lo espera, y ceden solo tantas como esperan
    (`Pool::give_way`). Las peticiones no usan `#[serde(flatten)]`: guardaría en memoria todos los campos desconocidos.
30. **CLK sin `.pcf`** (`board/auto.rs::port_roles`, `sim::ClockPorts`): decide el uso y desempata el nombre, porque un
    `ps2_clk` puede ser un dato y un `clk` puede llegar a los biestables por una compuerta.
