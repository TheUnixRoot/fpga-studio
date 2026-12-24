# fpga-studio

Un simulador de FPGA en un único binario de menos de 6 MB. Escribes Verilog en el navegador y el programa hace lo mismo que
una herramienta de fabricante: sintetiza a `LUT4`, `DFF`, `BRAM`, `DSP` y cadenas de acarreo, coloca y enruta sobre un
chip virtual, calcula el camino crítico y ejecuta **la netlist resultante** —tabla de verdad a tabla de verdad— en una
placa virtual con interruptores, LED, displays de 7 segmentos, pantalla VGA y puerto serie. También corrige prácticas:
una suite de pruebas en JSON puntúa cualquier diseño, desde el navegador o la terminal.

Sin Vivado, sin placa física, sin conexión a Internet y sin instalar nada más.

- [Arranque rápido](#arranque-rápido)
- [Primeros cinco minutos](#primeros-cinco-minutos)
- [Del Verilog al silicio](#del-verilog-al-silicio)
- [Resultados medidos](#resultados-medidos)
- [Los diez ejemplos](#los-diez-ejemplos)
- [Procesadores Mini-MIPS32, Mini-ARM32 y Mini-RV32I](#procesadores-mini-mips32-mini-arm32-y-mini-rv32i)
- [Verilog soportado](#verilog-soportado)
- [Importar netlists de Yosys](#importar-netlists-de-yosys)
- [Placa virtual y pines](#placa-virtual-y-pines)
- [Evaluador de prácticas](#evaluador-de-prácticas)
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
6. Elige **Caja que rebota (VGA)** y enciende el **Modo Turbo Display** en la placa. Con **Eco serie (UART)**, escribe en
   el terminal y el diseño te lo devuelve en mayúsculas.
7. Abre **Matriz sistólica 2×2** y apaga **DSP ON**: los mismos cuatro productos pasan a ocupar cientos de `LUT4`.
8. En **Evaluador (Testbench)**, elige la suite de la ALU, estropea una línea del Verilog y mira qué prueba lo detecta.

## Del Verilog al silicio

```text
Verilog ──► elaboración ──► puertas (AIG) ──► LUT4/DFF/BRAM/DSP ──► colocación ──► enrutado ──► STA ──► simulación
JSON de Yosys ───────────────────┘
```

| Etapa | Qué ocurre |
|---|---|
| **Elaboración** | Resuelve parámetros, jerarquía, `generate`, bucles, anchos y signos según IEEE 1364-2001. |
| **Síntesis** | Convierte cada `always` en funciones lógicas bit a bit. Propaga constantes, elimina lógica muerta y comparte sumadores. Avisa de *latches* accidentales y rechaza bucles combinacionales. |
| **Bloques dedicados** | Lleva las multiplicaciones a los `DSP`, empezando por las más caras, y las sumas, restas y comparaciones a las cadenas de acarreo. Lo que no quepa se hace con `LUT4`. |
| **Mapeo tecnológico** | Cubre la lógica con tablas de verdad de 4 entradas (`truth_table: u16`) buscando la mínima profundidad. Si no cabe en el chip, lo reintenta minimizando área. |
| **Colocación** | Empareja cada `LUT4` con su `DFF`, asigna un CLB a cada una y mejora el resultado con *simulated annealing* de semilla fija: el mismo fuente da siempre el mismo chip. |
| **Enrutado** | Traza cada conexión tramo a tramo por canales de capacidad limitada (*PathFinder*). |
| **STA** | Recorre todos los caminos entre registros y pines. El más lento fija `Fmax = 1000 / ns`. Compara con el reloj objetivo y busca cruces de reloj sin sincronizar. |
| **Simulación** | Evalúa la netlist ya mapeada, no el Verilog. |

### Los tres chips

Un CLB contiene 4 `LUT4` y 4 `DFF`. Un bloque `BRAM` guarda 8 Kbit (de 256×32 a 8192×1), con 2 lecturas y 1 escritura.
Un bloque `DSP` multiplica 18×18 bits, con o sin signo, y puede registrar el producto.

| Chip | Rejilla | LUT4 | DFF | BRAM | DSP | E/S |
|---|---|---:|---:|---:|---:|---:|
| `Tiny-256` (`tiny256`) | 8×8 | 256 | 256 | 2 | 0 | 48 |
| `Edu-1K` (`edu1k`) | 16×16 | 1024 | 1024 | 8 | 4 | 96 |
| `Lab-4K` (`lab4k`) | 32×32 | 4096 | 4096 | 16 | 16 | 128 |

Las cadenas de acarreo no gastan bloques propios: cada bit usa la `LUT4` de su posición y el acarreo baja en vertical, de
una a la siguiente y de un CLB al de debajo, sin pasar por los cables generales. Los DSP y las cadenas se pueden
desactivar en la barra superior, en la API y en la terminal para comparar.

### Modelo de retardos

| Elemento | ns | Elemento | ns |
|---|---:|---|---:|
| `LUT4` | 0,45 | Cable, por salto entre bloques | 0,22 |
| `DFF`, reloj → Q | 0,35 | Cable dentro del mismo CLB | 0,08 |
| `DFF`, *setup* | 0,25 | Por cada destino adicional (máx. 0,40) | 0,02 |
| Lectura de `BRAM` | 1,60 | Pad de E/S | 0,60 |
| `DSP`, factores → producto | 2,60 | Acarreo, entrada a la cadena | 0,12 |
| `DSP` registrado, *setup* | 2,10 | Acarreo, por cada bit | 0,06 |
| `DSP` registrado, reloj → producto | 0,45 | Acarreo → bit de suma | 0,18 |
| *Hold* de cualquier entrada síncrona | 0,10 | | |

Son valores didácticos, del orden de una FPGA pequeña de bajo consumo; no describen ningún chip comercial.

### Reloj objetivo, holgura y cruces de reloj

El reloj objetivo (50 MHz si no se indica otro; de 0,1 a 1000 MHz) no cambia el circuito: es la meta con la que se le
compara.

- **Holgura de *setup*** = periodo − camino crítico. Si es negativa, el diseño no llega: `TIMING VIOLATION`. Un camino
  que sale en un flanco del reloj y se captura en el contrario (`posedge` → `negedge`) solo dispone de medio periodo.
- **Holgura de *hold*** = camino más corto entre registros − 0,10 ns. Bajar la frecuencia no la arregla.
- **CDC.** Se avisa cuando un registro de un reloj, o el propio reloj usado como dato, llega a otro dominio sin pasar por
  dos biestables seguidos del reloj de destino. Pueden llevar reset, habilitación o un inversor. El simulador no reproduce la metaestabilidad: solo señala dónde puede aparecer.

En la API, `pll: {"clk_in_mhz": 12, "mul": 25, "div": 4}` calcula el objetivo como lo haría una PLL (75 MHz).

### ¿Cómo sé que la síntesis es correcta?

Hay dos simuladores independientes. `BehavioralSim` interpreta el RTL y `GateSim` solo conoce la netlist de `LUT4`,
`DFF`, `BRAM`, `DSP` y acarreos. Los tests les aplican los mismos estímulos y exigen que **todas las salidas coincidan bit
a bit en cada ciclo**, en los diez ejemplos, con los bloques dedicados y sin ellos. Durante el desarrollo se han contrastado
además con Icarus Verilog y Yosys sobre miles de diseños aleatorios; ninguno de los dos hace falta para compilar, probar o
usar el programa.

## Resultados medidos

Obtenidos con `fpga-studio synth <ejemplo>.v --pcf <ejemplo>.pcf --device <chip>`, sin más opciones:

| Ejemplo | Chip | LUT4 | DFF | BRAM | DSP | Camino crítico (ns) | Fmax (MHz) |
|---|---|---:|---:|---:|---:|---:|---:|
| `01_alu_8bit` | Tiny-256 | 85 (33 %) | 0 | 0 | 0 | 8,43 | 118,6 |
| `02_traffic_fsm` | Tiny-256 | 33 (13 %) | 11 | 0 | 0 | 3,71 | 269,5 |
| `03_pipeline_timing` (`PIPELINED = 0`) | Tiny-256 | 32 (13 %) | 25 | 0 | 0 | 5,80 | 172,4 |
| `03_pipeline_timing` (`PIPELINED = 1`) | Tiny-256 | 32 (13 %) | 100 | 0 | 0 | 2,93 | 341,3 |
| `04_bram_counter_rom` | Tiny-256 | 18 (7 %) | 9 | 1 | 0 | 4,20 | 238,1 |
| `05_mini_mips32` | Edu-1K | 305 (30 %) | 24 | 3 | 0 | 14,39 | 69,5 |
| `06_mini_arm32` | Edu-1K | 361 (35 %) | 26 | 3 | 0 | 18,03 | 55,5 |
| `07_vga_bouncing_box` | Tiny-256 | 171 (67 %) | 59 | 0 | 0 | 8,97 | 111,5 |
| `08_uart_echo_fsm` | Tiny-256 | 196 (77 %) | 85 | 1 | 0 | 5,97 | 167,5 |
| `09_mini_systolic_2x2` | Edu-1K | 310 (30 %) | 169 | 2 | 4 | 6,37 | 157,0 |
| `10_mini_rv32i` | Edu-1K | 347 (34 %) | 49 | 3 | 0 | 14,29 | 70,0 |

**Los tres procesadores, cara a cara en `Edu-1K`**

| | Mini-MIPS32 | Mini-ARM32 | Mini-RV32I |
|---|---:|---:|---:|
| LUT4 | 305 | 361 | 347 |
| DFF | 24 | 26 | 49 |
| BRAM | 3 | 3 | 3 |
| Fmax con cadenas de acarreo (MHz) | 69,5 | 55,5 | 70,0 |
| Fmax sin ellas (MHz) | 41,7 | 35,7 | 38,8 |

El Mini-RV32I incluye además la salida a la pantalla VGA, que explica sus 25 `DFF` de más.

**Bloques DSP** (`09_mini_systolic_2x2` en `Edu-1K`: cuatro productos de 8×8 acumulados)

| | LUT4 | DFF | DSP | Fmax (MHz) |
|---|---:|---:|---:|---:|
| DSP ON, Carry Chains ON | 310 | 169 | 4 | 157,0 |
| DSP OFF, Carry Chains ON | 611 | 233 | 0 | 67,9 |
| DSP ON, Carry Chains OFF | 353 | 169 | 4 | 88,8 |
| DSP OFF, Carry Chains OFF | 930 | 233 | 0 | 63,1 |

**Cadenas de acarreo** (los DSP no influyen: solo el 09 multiplica)

| Ejemplo | LUT4 ON | LUT4 OFF | Fmax ON (MHz) | Fmax OFF (MHz) | Mejora |
|---|---:|---:|---:|---:|---:|
| `01_alu_8bit` | 85 | 92 | 118,6 | 97,1 | ×1,22 |
| `02_traffic_fsm` | 33 | 35 | 269,5 | 243,3 | ×1,11 |
| `03_pipeline_timing` | 32 | 66 | 172,4 | 51,2 | ×3,37 |
| `04_bram_counter_rom` | 18 | 20 | 238,1 | 238,1 | ×1,00 |
| `05_mini_mips32` | 305 | 382 | 69,5 | 41,7 | ×1,67 |
| `06_mini_arm32` | 361 | 427 | 55,5 | 35,7 | ×1,55 |
| `07_vga_bouncing_box` | 171 | 162 | 111,5 | 109,2 | ×1,02 |
| `08_uart_echo_fsm` | 196 | 193 | 167,5 | 165,8 | ×1,01 |
| `09_mini_systolic_2x2` | 310 | 353 | 157,0 | 88,8 | ×1,77 |
| `10_mini_rv32i` | 347 | 410 | 70,0 | 38,8 | ×1,80 |

Cuanto más ancho es el sumador del camino crítico, más se gana. Donde solo hay contadores cortos (07 y 08) la cadena puede
costar alguna `LUT4` más y casi no se nota en la `Fmax`.

En `Tiny-256` los procesadores fallan a propósito:

```text
error[RESOURCE_OVERFLOW]: El diseño no cabe en Tiny-256: LUT4 305/256 (119 %), BRAM 3/2 (150 %), E/S 50/48 (104 %). Prueba con el chip Edu-1K
error[RESOURCE_OVERFLOW]: El diseño no cabe en Tiny-256: LUT4 361/256 (141 %), BRAM 3/2 (150 %), E/S 50/48 (104 %). Prueba con el chip Edu-1K
error[RESOURCE_OVERFLOW]: El diseño no cabe en Tiny-256: LUT4 347/256 (136 %), BRAM 3/2 (150 %), E/S 75/48 (156 %). Prueba con el chip Edu-1K
```

## Los diez ejemplos

| Ejemplo | Qué enseña |
|---|---|
| `01_alu_8bit` | Lógica combinacional e indicadores aritméticos |
| `02_traffic_fsm` | Máquina de estados con temporizador |
| `03_pipeline_timing` | Segmentar un camino crítico largo |
| `04_bram_counter_rom` | Memoria en `BRAM` y contador |
| `05_mini_mips32`, `06_mini_arm32`, `10_mini_rv32i` | Procesadores monociclo de 32 bits |
| `07_vga_bouncing_box` | Dibujar en la pantalla píxel a píxel, con animación |
| `08_uart_echo_fsm` | Receptor y transmisor serie 8N1 con una FIFO en `BRAM` |
| `09_mini_systolic_2x2` | Matriz sistólica: el producto de matrices de los aceleradores de IA, un `DSP` por celda |

## Procesadores Mini-MIPS32, Mini-ARM32 y Mini-RV32I

Son CPU monociclo de 32 bits escritas en Verilog (`crates/fpga-core/examples_hdl/`) y sintetizadas como cualquier otro
diseño. Banco de registros (`regs`), instrucciones (`imem`, 256 palabras) y datos (`dmem`, 256 palabras) ocupan un
bloque `BRAM` cada uno. El `pc` tiene 10 bits, los justos para `imem`.

| Dirección | Función |
|---|---|
| `0x000`–`0x0EF`, `0x100`–`0x3FF` | `dmem` |
| `0xF0` (lectura) | los 16 interruptores |
| `0xF8` (escritura, solo RV32I) | un píxel de la pantalla: `{8'b0, y[5:0], x[5:0], rgb[11:0]}` |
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

**Mini-RV32I** — codificación RV32I oficial. Registros `x0`–`x31` o con sus nombres del ABI (`a0`, `t0`, `sp`…).

| Tipo | Instrucciones |
|---|---|
| Aritmética y lógica | `add` `sub` `and` `or` `slt` `addi` `lui` |
| Memoria | `lw` `sw` |
| Saltos | `beq` `bne` `jal` `jalr` |
| Pseudoinstrucciones | `nop` `li` `mv` `neg` `beqz` `bnez` `j` `jr` `call` `ret` |

Los inmediatos tienen 12 bits con signo; `li` admite cualquier constante de 32 bits y usa `lui` cuando hace falta.

```asm
# Mini-MIPS32: cuenta en los LED
        addi $t0, $zero, 0
bucle:  addi $t0, $t0, 1
        sw   $t0, 0xFC($zero)
        j    bucle
```

```asm
# Mini-RV32I: pinta la pantalla de rojo, un píxel por vuelta, fila a fila
        li   t0, 0xF00          # y = 0, x = 0, rojo
        li   t1, 0x1000         # sumar 1 a x; al llegar a 64 pasa a la fila siguiente
bucle:  sw   t0, 0xF8(zero)
        add  t0, t0, t1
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

Los `SB_MAC16` de iCE40 y los `$mul` pasan a bloques `DSP`, y los `SB_CARRY`, a la cadena de acarreo.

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
| `VGA_X[0..5]`, `VGA_Y[0..5]` | salida | Coordenadas del píxel; (0, 0) es la esquina superior izquierda |
| `VGA_RGB[0..11]` | salida | Color RGB444: `[11:8]` rojo, `[7:4]` verde, `[3:0]` azul |
| `VGA_WE` | salida | A 1, pinta el píxel en el flanco de subida del reloj |
| `VGA_CLEAR` | salida | Opcional: pone la pantalla en negro; gana a `VGA_WE` |
| `UART_TX` | salida | Puerto serie 8N1, del diseño a la placa; en reposo vale 1 |
| `UART_RX` | entrada | Puerto serie 8N1, de la placa al diseño; en reposo vale 1 |

**Pantalla VGA de 64×64.** No hay sincronismos: el diseño escribe píxeles en una memoria de imagen y la placa los conserva.

```text
set_io vga_x[5:0]     VGA_X[5:0]
set_io vga_y[5:0]     VGA_Y[5:0]
set_io vga_rgb[11:0]  VGA_RGB[11:0]
set_io vga_we         VGA_WE
```

El **Modo Turbo Display** ejecuta una ráfaga de ciclos por fotograma (4096 pintan la pantalla entera) sin grabar ondas.

**Terminal UART.** Cada bit dura 8 ciclos de reloj si no se elige otra velocidad (de 2 a 65 535); el diseño debe usar la
misma. Los bytes enviados esperan en una cola a que avance el reloj.

Sin `.pcf`, los pines se asignan por el nombre de los puertos y se indica con una nota. `CLK` va al
puerto que el diseño use como reloj; si hay varios, tiene preferencia el que además se llame así (`clk`, `clock`…). Un segundo reloj
acaba en un interruptor, con un aviso.

## Evaluador de prácticas

`fpga-studio grade` y la pestaña **Evaluador (Testbench)** compilan el diseño, lo prueban sobre la netlist y dan una nota.
Hay cuatro suites incluidas —`preset:alu`, `preset:traffic`, `preset:uart` y `preset:rv32i`—, y cualquiera puede escribir
la suya:

```json
{
  "name": "Contador",
  "device": "tiny256",
  "pcf": "set_io clk CLK\nset_io rst RST\nset_io led[7:0] LED[7:0]\n",
  "max_lut4": 40,
  "min_fmax_mhz": 100,
  "forbid_latches": true,
  "tests": [
    { "name": "Cuenta tras el reset", "points": 2, "steps": [
      { "reset": true, "expect_led": 0 },
      { "cycles": 10, "expect_led": 10, "expect_led_mask": "0xFF" }
    ] }
  ]
}
```

```bash
fpga-studio grade contador.v --suite contador.json
fpga-studio grade alu.v --suite preset:alu --json
```

| Nivel | Campos |
|---|---|
| Suite | `name`, `description`, `device`, `pcf`, `uart_cycles_per_bit`, `tests` |
| Restricciones | `max_lut4`, `max_dff`, `max_bram`, `max_dsp`, `min_fmax_mhz`, `forbid_latches` |
| Prueba | `name`, `points` (1 si falta), `steps` |
| Estímulos de un paso | `bram_program` con `isa` y `memory`, `reset`, `sw`, `btn`, `uart_rx_text`, `cycles` |
| Comprobaciones de un paso | `expect_led` con `expect_led_mask`, `expect_seg`, `expect_uart_tx_contains`, `expect_vga_pixel` (`x`, `y`, `rgb`) |

Cada prueba arranca en una placa recién configurada, y en cada paso el orden es siempre el de la tabla: los mandos cambian
después del reset. `"expect_uart_tx_contains": ""` exige que no se haya transmitido nada y que la línea esté en reposo.
Una prueba da todos sus puntos o ninguno. Para aprobar hay que superar todas las pruebas y todas las restricciones. Un campo mal escrito es un
error, no se ignora. Límites por suite: 200 pruebas, 5000 pasos, 20 000 comprobaciones, 2 millones de ciclos y
512 KB.

El código de salida sirve para corregir en lote: **0** aprueba, **1** falla alguna prueba o restricción (o no cabe en el
chip), **2** el Verilog no compila, le faltan puertos que pide la suite o la suite no es válida.

## Línea de comandos

```bash
fpga-studio serve [--host 0.0.0.0] [--port 8080] [--open]
fpga-studio synth <archivo.v|archivo.json> [--device tiny256|edu1k|lab4k] [--pcf pines.pcf] [--top módulo] [--json]
                  [--target-mhz 50] [--no-dsp] [--no-carry]
fpga-studio sim   <archivo.v|archivo.json> [--device edu1k] [--cycles 100] [--switches 0x1234] [--buttons 0b00001]
                  [--program prog.asm --isa mips|arm|rv32i] [--vcd salida.vcd] [--json]
fpga-studio grade <archivo.v|archivo.json> --suite <suite.json|preset:alu> [--device …] [--pcf …] [--json]
```

`sim` y `grade` admiten también `--target-mhz`, `--no-dsp` y `--no-carry`. El código de salida es distinto de 0 si hay
errores. Con `--json`, los errores también salen en JSON.

## API REST

| Método y ruta | Cuerpo o parámetros |
|---|---|
| `GET /api/health`, `/api/devices`, `/api/examples` | — |
| `POST /api/synthesize` | `source`, `device_id`, `pcf?`, `kind?` (`verilog`\|`yosys`), `top?`, `use_dsp?`, `use_carry_chains?`, `target_freq_mhz?` o `pll?`, `uart_cycles_per_bit?` |
| `GET /api/report` | Informe de la última síntesis de la sesión |
| `POST /api/bram/load` | `memory`, `mode` o `isa` (`mips`\|`arm`\|`rv32i`\|`hex`), `source` |
| `POST /api/sim/inputs` | `switches?`, `buttons?`, `reset?` |
| `POST /api/sim/step` | `cycles?` (1 a 100 000) |
| `POST /api/sim/run-burst` | `cycles` (1 a 50 000), `fast_mode?` (sin grabar ondas; `true` si falta) |
| `POST /api/sim/reset` | — |
| `GET /api/sim/state` | `samples?`, `signals?`, `bram?` |
| `GET /api/sim/vcd` | — |
| `GET /api/board/vga` | Imagen de 64×64: RGB de 8 bits por canal, en base64 |
| `GET /api/board/uart` | Texto recibido, bytes en cola y errores de trama |
| `POST /api/board/uart/send` | `text?`, `bytes?`, `uart_cycles_per_bit?` |
| `GET /api/grade/presets` | Las suites incluidas |
| `POST /api/grade` | `source`, `suite` o `preset`, y las opciones de `/api/synthesize` salvo `uart_cycles_per_bit`, que va en la suite |

Las rutas de `sim` aceptan además `samples`, `signals`, `bram`, `vga_since` y `uart_since`: qué debe llevar la respuesta. En
`vga_since` va la `revision` de la última imagen recibida, para no repetirla. Una evaluación que agota el tiempo del
servidor devuelve 503, nunca una nota.

Todas las rutas de simulación y de la placa aceptan `session`: cada sesión es una placa independiente. Los errores devuelven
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
| `crates/fpga-core` | Motor puro y determinista: Verilog, Yosys, síntesis, P&R, STA, simuladores, placa, ensamblador, evaluador |
| `crates/fpga-server` | CLI, API REST y servidor de la interfaz |
| `web/` | Interfaz en HTML, CSS y módulos ES, incrustada en el binario; sin Node ni dependencias |
| `STATE.md` | Estado de los hitos y decisiones de diseño |


## Licencia

[Apache 2.0](LICENSE).
