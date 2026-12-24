# fpga-studio

Un simulador de FPGA en un único binario de menos de 5 MB. Escribes Verilog en el navegador y el programa hace lo mismo que
una herramienta de fabricante: sintetiza a `LUT4` + `DFF` + `BRAM`, coloca y enruta sobre un chip virtual, calcula el
camino crítico y ejecuta **la netlist resultante** —tabla de verdad a tabla de verdad— en una placa virtual con
interruptores, LED y displays de 7 segmentos.

Sin Vivado, sin placa física, sin conexión a Internet y sin instalar nada más.

- [Arranque rápido](#arranque-rápido)
- [Primeros cinco minutos](#primeros-cinco-minutos)
- [Del Verilog al silicio](#del-verilog-al-silicio)
- [Resultados medidos](#resultados-medidos)
- [Procesadores Mini-MIPS32 y Mini-ARM32](#procesadores-mini-mips32-y-mini-arm32)
- [Verilog soportado](#verilog-soportado)
- [Importar netlists de Yosys](#importar-netlists-de-yosys)
- [Placa virtual y pines](#placa-virtual-y-pines)
- [Línea de comandos](#línea-de-comandos) · [API REST](#api-rest)
- [Desarrollo](#desarrollo)

## Arranque rápido

**Docker**

```bash
docker compose up --build        # http://localhost:8080
```

**Linux** (Rust 1.85 o posterior)

```bash
cargo build --release
./target/release/fpga-studio     # equivale a: serve --host 0.0.0.0 --port 8080
```

**Windows**

Ejecuta `fpga-studio.exe` y abre <http://localhost:8080>. El `.exe` se compila en Windows con `cargo build --release`,
o desde Linux con `scripts/build_targets.sh` (necesita `mingw-w64` y `rustup target add x86_64-pc-windows-gnu`). El
workflow `release.yml` genera los binarios de ambos sistemas.

> Por defecto el servidor escucha en todas las interfaces y no pide contraseña: es cómodo para compartirlo en un
> aula. Para uso personal, `fpga-studio serve --host 127.0.0.1 --open`.

## Primeros cinco minutos

1. Al abrir la página ya está sintetizada una ALU. En **Placa virtual**, mueve los interruptores: `SW7..0` y `SW15..8`
   son los operandos y los pulsadores eligen la operación.
2. Elige el ejemplo **03** y activa **Camino crítico (STA)** en la pestaña del chip. En el código, cambia
   `localparam PIPELINED = 0;` por `1`, pulsa `Ctrl+Intro` y compara la `Fmax`.
3. Elige **Mini-MIPS32** e intenta sintetizarlo en **Tiny-256**: no cabe, y el informe dice exactamente qué falta.
4. En **Edu-1K** sí cabe. En **Programa BRAM** carga «Suma de vector» y enciende el reloj automático: cambias el
   programa de la CPU sin volver a sintetizar la FPGA.
5. En **Analizador lógico** mira cómo avanza `pc` y descarga el `.vcd`.

## Del Verilog al silicio

```text
Verilog ──► elaboración ──► puertas (AIG) ──► LUT4/DFF/BRAM ──► colocación ──► enrutado ──► STA ──► simulación
JSON de Yosys ───────────────────┘
```

| Etapa | Qué ocurre |
|---|---|
| **Elaboración** | Resuelve parámetros, jerarquía, `generate`, bucles, anchos y signos según IEEE 1364-2001. |
| **Síntesis** | Convierte cada `always` en funciones lógicas bit a bit. Propaga constantes, elimina lógica muerta y comparte sumadores. Avisa de *latches* accidentales y rechaza bucles combinacionales. |
| **Mapeo tecnológico** | Cubre la lógica con tablas de verdad de 4 entradas (`truth_table: u16`) buscando la mínima profundidad. Si no cabe en el chip, lo reintenta minimizando área. |
| **Colocación** | Empareja cada `LUT4` con su `DFF`, asigna un CLB a cada una y mejora el resultado con *simulated annealing* de semilla fija: el mismo fuente da siempre el mismo chip. |
| **Enrutado** | Traza cada conexión tramo a tramo por canales de capacidad limitada (*PathFinder*). |
| **STA** | Recorre todos los caminos entre registros y pines. El más lento fija `Fmax = 1000 / ns`. |
| **Simulación** | Evalúa la netlist ya mapeada, no el Verilog. |

### Los tres chips

Un CLB contiene 4 `LUT4` y 4 `DFF`. Un bloque `BRAM` guarda 8 Kbit (de 256×32 a 8192×1), con 2 lecturas y 1 escritura.

| Chip | Rejilla | LUT4 | DFF | BRAM | E/S |
|---|---|---:|---:|---:|---:|
| `Tiny-256` (`tiny256`) | 8×8 | 256 | 256 | 2 | 48 |
| `Edu-1K` (`edu1k`) | 16×16 | 1024 | 1024 | 8 | 96 |
| `Lab-4K` (`lab4k`) | 32×32 | 4096 | 4096 | 16 | 128 |

### Modelo de retardos

| Elemento | ns | Elemento | ns |
|---|---:|---|---:|
| `LUT4` | 0,45 | Cable, por salto entre bloques | 0,22 |
| `DFF`, reloj → Q | 0,35 | Cable dentro del mismo CLB | 0,08 |
| `DFF`, *setup* | 0,25 | Por cada destino adicional (máx. 0,40) | 0,02 |
| Lectura de `BRAM` | 1,60 | Pad de E/S | 0,60 |

Son valores didácticos, del orden de una FPGA pequeña de bajo consumo; no describen ningún chip comercial.

### ¿Cómo sé que la síntesis es correcta?

Hay dos simuladores independientes. `BehavioralSim` interpreta el RTL y `GateSim` solo conoce la netlist de `LUT4`,
`DFF` y `BRAM`. Los tests les aplican los mismos estímulos y exigen que **todas las salidas coincidan bit a bit en cada
ciclo**, en los seis ejemplos y en los dos procesadores. Durante el desarrollo se han contrastado además con Icarus
Verilog y Yosys sobre miles de diseños aleatorios; ninguno de los dos hace falta para compilar, probar o usar el programa.

## Resultados medidos

Obtenidos con `fpga-studio synth <ejemplo>.v --pcf <ejemplo>.pcf --device <chip>`:

| Ejemplo | Chip | LUT4 | DFF | BRAM | Camino crítico (ns) | Fmax (MHz) |
|---|---|---:|---:|---:|---:|---:|
| `01_alu_8bit` | Tiny-256 | 92 (36 %) | 0 | 0 | 10,30 | 97,1 |
| `02_traffic_fsm` | Tiny-256 | 35 (14 %) | 11 | 0 | 4,11 | 243,3 |
| `03_pipeline_timing` (`PIPELINED = 0`) | Tiny-256 | 66 (26 %) | 25 | 0 | 19,54 | 51,2 |
| `03_pipeline_timing` (`PIPELINED = 1`) | Tiny-256 | 63 (25 %) | 100 | 0 | 5,84 | 171,2 |
| `04_bram_counter_rom` | Tiny-256 | 20 (8 %) | 9 | 1 | 4,20 | 238,1 |
| `05_mini_mips32` | Edu-1K | 382 (37 %) | 24 | 3 | 23,99 | 41,7 |
| `06_mini_arm32` | Edu-1K | 427 (42 %) | 26 | 3 | 28,00 | 35,7 |

En `Tiny-256` los dos procesadores fallan a propósito:

```text
error[RESOURCE_OVERFLOW]: El diseño no cabe en Tiny-256: LUT4 382/256 (149 %), BRAM 3/2 (150 %), E/S 50/48 (104 %). Prueba con el chip Edu-1K
error[RESOURCE_OVERFLOW]: El diseño no cabe en Tiny-256: LUT4 427/256 (167 %), BRAM 3/2 (150 %), E/S 50/48 (104 %). Prueba con el chip Edu-1K
```

## Procesadores Mini-MIPS32 y Mini-ARM32

Son CPU monociclo de 32 bits escritas en Verilog (`crates/fpga-core/examples_hdl/`) y sintetizadas como cualquier otro
diseño. Banco de registros (`regs`), instrucciones (`imem`, 256 palabras) y datos (`dmem`, 256 palabras) ocupan un
bloque `BRAM` cada uno. El `pc` tiene 10 bits, los justos para `imem`.

| Dirección | Función |
|---|---|
| `0x000`–`0x0EF`, `0x100`–`0x3FF` | `dmem` |
| `0xF0` (lectura) | los 16 interruptores |
| `0xFC` (escritura) | LED y displays (`LED[15:0]`, `SEG_VAL[15:0]`) |

**Mini-MIPS32** — codificación MIPS32 auténtica, sin *delay slot*.

| Tipo | Instrucciones |
|---|---|
| Aritmética y lógica | `add` `sub` `and` `or` `slt` `addi` |
| Memoria | `lw` `sw` |
| Saltos | `beq` `bne` `j` |
| Otras | `nop`, y las pseudoinstrucciones `move`, `li`, `b` |

**Mini-ARM32** — codificación A32 auténtica. Cualquier instrucción admite condición `EQ`, `NE`, `MI`, `PL` o `AL`.

| Tipo | Instrucciones |
|---|---|
| Aritmética y lógica | `ADD` `SUB` `AND` `ORR` `MOV`, con sufijo `S` opcional |
| Comparación | `CMP` (flags `N` y `Z`) |
| Memoria | `LDR` `STR` |
| Saltos | `B` `BEQ` `BNE` `BMI` `BPL` |

Los inmediatos van de `#0` a `#255`. Leer `r15` devuelve `PC + 8`, como en ARM.

```asm
# Mini-MIPS32: cuenta en los LED
        addi $t0, $zero, 0
bucle:  addi $t0, $t0, 1
        sw   $t0, 0xFC($zero)
        j    bucle
```

En la pestaña **Programa BRAM**, «Ensamblar y cargar en BRAM» escribe el programa en `imem` y reinicia la CPU sin repetir
la síntesis. Vienen dos programas por procesador: Fibonacci (termina mostrando 6765) y suma de vector (1234). Desde la
terminal:

```bash
fpga-studio sim crates/fpga-core/examples_hdl/05_mini_mips32.v \
    --program mi_programa.asm --isa mips --cycles 200 --vcd ondas.vcd
```

## Verilog soportado

Subconjunto sintetizable de Verilog-2001:

- Módulos con puertos ANSI o clásicos, `parameter`/`localparam`, jerarquía por nombre o posición, `generate`.
- `wire`, `reg`, `integer`, vectores, `signed` y memorias `reg [W-1:0] m [0:D-1]`.
- `assign`, `always @(*)`, `always @(posedge clk [or posedge rst])` y sus variantes con `negedge`.
- `if`, `case`/`casez`/`casex`, `for` de límites constantes, `function`, `initial` para valores iniciales.
- Todos los operadores habituales. `/` y `%` se aceptan, pero cuestan mucha lógica.
- `` `define `` sin argumentos, `` `ifdef ``. Los bancos de pruebas del mismo fichero se ignoran.

Conviene saber:

- **Memorias.** Van a `BRAM`, con lectura asíncrona o registrada y un único puerto de escritura. Si el código necesita
  algo que una BRAM no puede hacer (borrarla entera en el reset, dos escrituras por ciclo) y la memoria tiene como mucho
  2048 bits, se construye con biestables y se indica con una nota.
- **Dos estados.** No hay `x` ni `z`: lo que no se inicializa vale 0, como al configurar una FPGA real.
- ***Latches*.** Dan un aviso con la línea y se implementan como un lazo de LUT.
- **Fuera del subconjunto,** con un mensaje que lo explica: `task`, `inout`, `$readmemh`, retardos y SystemVerilog.

## Importar netlists de Yosys

El botón **Importar JSON Yosys** (o arrastrar el fichero) acepta la salida de `write_json`:

```bash
yosys -p "read_verilog diseño.v; synth_ice40 -json out.json"
yosys -p "read_verilog diseño.v; synth -flatten -lut 4; write_json out.json"
```

Reconoce las celdas iCE40 (`SB_LUT4`, `SB_CARRY`, `SB_DFF*`, `SB_RAM40_4K*`), `$lut`, las puertas `$_AND_`, `$_MUX_`…,
los biestables `$_DFF_*`, `$_SDFF_*`, `$_DFFE_*`, los *latches*, las memorias `$mem`/`$mem_v2` y la mayoría de celdas de
palabra (`$add`, `$div`, `$mux`, `$dff`…). Todo se convierte a la misma netlist y pasa por el mismo P&R y STA.

> Si el diseño tiene memorias, usa `synth_ice40`: `synth -lut 4` a secas las deshace en miles de biestables y el
> procesador, por ejemplo, ya no cabe en ningún chip.

## Placa virtual y pines

Los puertos se conectan a la placa con un `.pcf`, igual que en las herramientas de iCE40:

```text
# un bit, o un rango entero
set_io clk       CLK
set_io a[0]      SW[0]
set_io led[7:0]  LED[7:0]
```

| Pin | Sentido | Descripción |
|---|---|---|
| `CLK`, `RST` | entrada | Reloj de la placa y botón RESET |
| `SW[0..15]` | entrada | Interruptores |
| `BTN[0..4]` | entrada | Pulsadores `BTNC`, `BTNU`, `BTND`, `BTNL`, `BTNR` |
| `LED[0..15]` | salida | LED |
| `SEG_VAL[0..15]` | salida | Valor de 16 bits que la placa muestra en los 4 displays |
| `AN[0..3]`, `SEG[0..6]` | salida | Alternativa multiplexada, activa a nivel bajo (`SEG[0]` = segmento a) |

Sin `.pcf`, los pines se asignan por el nombre de los puertos y se indica con una nota.

## Línea de comandos

```bash
fpga-studio serve [--host 0.0.0.0] [--port 8080] [--open]
fpga-studio synth <archivo.v|archivo.json> [--device tiny256|edu1k|lab4k] [--pcf pines.pcf] [--top módulo] [--json]
fpga-studio sim   <archivo.v|archivo.json> [--device edu1k] [--cycles 100] [--switches 0x1234] [--buttons 0b00001]
                  [--program prog.asm --isa mips|arm] [--vcd salida.vcd] [--json]
```

El código de salida es distinto de 0 si hay errores. Con `--json`, los errores también salen en JSON.

## API REST

| Método y ruta | Cuerpo o parámetros |
|---|---|
| `GET /api/health`, `/api/devices`, `/api/examples` | — |
| `POST /api/synthesize` | `source`, `device_id`, `pcf?`, `kind?` (`verilog`\|`yosys`), `top?` |
| `GET /api/report` | Informe de la última síntesis de la sesión |
| `POST /api/bram/load` | `memory`, `mode` (`mips`\|`arm`\|`hex`), `source` |
| `POST /api/sim/inputs` | `switches?`, `buttons?`, `reset?` |
| `POST /api/sim/step` | `cycles?` (1 a 100 000) |
| `POST /api/sim/reset` | — |
| `GET /api/sim/state` | `samples?`, `signals?`, `bram?` |
| `GET /api/sim/vcd` | — |

Todas las rutas de simulación aceptan `session`: cada sesión es una placa independiente. Los errores devuelven
`{"ok": false, "error": "…", "diagnostics": [{"severity", "code", "message", "line", "col"}]}`.

```bash
curl -s localhost:8080/api/synthesize -H 'content-type: application/json' \
  -d '{"device_id":"tiny256","source":"module t(input [3:0] sw, output [3:0] led); assign led = ~sw; endmodule"}'
```

## Desarrollo

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
scripts/build_targets.sh         # binarios de Linux y, si se puede, Windows en dist/
```

| Ruta | Contenido |
|---|---|
| `crates/fpga-core` | Motor puro y determinista: Verilog, Yosys, síntesis, P&R, STA, simuladores, placa, ensamblador |
| `crates/fpga-server` | CLI, API REST y servidor de la interfaz |
| `web/` | Interfaz en HTML, CSS y módulos ES, incrustada en el binario; sin Node ni dependencias |
| `STATE.md` | Estado de los hitos y decisiones de diseño |


## Licencia

[Apache 2.0](LICENSE).
