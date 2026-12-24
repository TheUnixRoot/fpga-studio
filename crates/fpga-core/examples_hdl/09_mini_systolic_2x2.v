// ============================================================================
//  mini_systolic_2x2 : matriz sistólica de 2 x 2 que multiplica matrices, C = A x W
// ============================================================================
//  Es, en miniatura, el corazón de un acelerador de redes neuronales. Cada elemento de
//  proceso (PE) tiene un multiplicador y un acumulador, y solo habla con sus vecinos: los
//  datos entran por los bordes y avanzan un PE por ciclo, al compás, como el pulso de la
//  sangre (de ahí "sistólica"). Ningún dato se vuelve a leer de memoria.
//
//                w10 w00      w11 w01  .          Salida estacionaria: C(i,j) se queda
//                   |            |                quieto y se acumula en el PE(i,j).
//                   v            v
//     a01 a00 --> [PE00] -a-> [PE01]              En cada ciclo, cada PE hace
//                   |w           |w                   C <= C + a * w
//                   v            v                y entrega a a la derecha y w hacia abajo.
//   a11 a10 . --> [PE10] -a-> [PE11]
//
//  El punto es un ciclo de retraso: la fila 1 y la columna 1 entran más tarde para que cada
//  pareja (a, w) se encuentre en su PE. Qué multiplica cada uno en cada paso:
//
//     paso     PE00        PE01        PE10        PE11
//      0     a00*w00        -           -           -
//      1     a01*w10     a00*w01     a10*w00        -
//      2        -        a01*w11     a11*w10     a10*w01
//      3        -           -           -        a11*w11
//      4     (el último producto llega a su acumulador)
//
//  Los números son enteros sin signo de 8 bits y cada C tiene 17. Los cuatro productos usan
//  un bloque DSP cada uno; si se desactivan los DSP salen cientos de LUT4: compáralo.
//
//    BTNU, BTND  cargan la fila 0 o la fila 1 de W con {SW[15:8], SW[7:0]}
//    BTNC        pasa a la siguiente de las 8 matrices A de la memoria
//    BTNL, BTNR  eligen el resultado que se ve en el visualizador (marco blanco en pantalla)
//
//  Pantalla: un cuadrante por resultado, del azul (0) al rojo (64512 o más) pasando por
//  verde y amarillo. LED[3:0]: estado (carga, cálculo, listo, pinta); LED[7:4]: resultado
//  elegido (C00, C01, C10, C11); LED[10:8]: número de la matriz A; LED[15]: bit 16 del
//  resultado, que no cabe en el visualizador.
// ============================================================================
module mini_systolic_2x2 (
    input  wire        clk,
    input  wire        rst,        // reset síncrono; W conserva lo último que se cargó
    input  wire        btnc,
    input  wire        btnu,
    input  wire        btnd,
    input  wire        btnl,
    input  wire        btnr,
    input  wire [15:0] sw,
    output reg  [5:0]  vga_x,
    output reg  [5:0]  vga_y,
    output reg  [11:0] vga_rgb,
    output reg         vga_we,
    output reg         vga_clear,
    output wire [15:0] led,
    output wire [15:0] seg_val
);
    // ------------------------------------------------------------------- Botones
    // Cada pulsación cuenta una sola vez, dure lo que dure.
    reg  [4:0] previo;
    wire [4:0] botones, pulsado;
    assign botones = {btnr, btnl, btnd, btnu, btnc};
    assign pulsado = botones & ~previo;
    always @(posedge clk) previo <= botones;

    wire otra_a, carga_w, recalcula;
    assign otra_a    = pulsado[0];
    assign carga_w   = pulsado[1] | pulsado[2];
    assign recalcula = otra_a | carga_w;

    reg [2:0] matriz;              // matriz A en uso
    reg [1:0] elegido;             // resultado en el visualizador: {fila, columna}
    always @(posedge clk) begin
        if (rst) begin
            matriz  <= 3'd0;
            elegido <= 2'd0;
        end else begin
            if (otra_a)     matriz  <= matriz + 3'd1;
            if (pulsado[3]) elegido <= elegido - 2'd1;
            if (pulsado[4]) elegido <= elegido + 2'd1;
        end
    end

    // --------------------------------------------------------- Máquina de estados
    localparam CARGA   = 2'd0;     // vacía los PE y pide a las memorias la primera palabra
    localparam CALCULO = 2'd1;     // los datos recorren la matriz: 5 pasos
    localparam LISTO   = 2'd2;     // C es definitiva
    localparam PINTA   = 2'd3;     // dibuja el mapa de calor una y otra vez

    reg [1:0]  estado;
    reg [2:0]  paso;
    reg [11:0] barrido;            // {fila, columna} del píxel que se está calculando

    always @(posedge clk) begin
        if (rst || recalcula) begin
            estado <= CARGA;
        end else begin
            case (estado)
                CARGA: begin
                    paso   <= 3'd0;
                    estado <= CALCULO;
                end
                CALCULO: begin
                    paso <= paso + 3'd1;
                    if (paso == 3'd4)
                        estado <= LISTO;
                end
                LISTO: begin
                    barrido <= 12'd0;
                    estado  <= PINTA;
                end
                default: barrido <= barrido + 12'd1;
            endcase
        end
    end

    // ------------------------------------------------------------- Memorias (BRAM)
    // Cada palabra trae lo que entra a la vez en la matriz: una columna de A y una fila de W.
    reg [15:0] mem_a [0:15];       // {a1k, a0k} en la dirección {matriz, k}
    reg [15:0] mem_w [0:1];        // {wk0, wk1} en la dirección k
    reg [15:0] col_a, fila_w;
    wire       k;
    assign k = (estado == CALCULO);

    always @(posedge clk) begin
        if (carga_w)
            mem_w[pulsado[2]] <= sw;
        col_a  <= mem_a[{matriz, k}];
        fila_w <= mem_w[k];
    end

    // ---------------------------------------------------------- Entrada escalonada
    // Solo los pasos 0 y 1 traen datos. El resto del tiempo a vale 0 y entonces los productos
    // son 0 valga w lo que valga: a w no hace falta anularla.
    wire       limpia, hay_dato;
    wire [7:0] a0, a1, w0, w1;
    assign limpia   = (estado == CARGA);
    assign hay_dato = (estado == CALCULO) && (paso < 3'd2);
    assign a0 = hay_dato ? col_a[7:0]  : 8'd0;
    assign a1 = hay_dato ? col_a[15:8] : 8'd0;
    assign w0 = fila_w[15:8];
    assign w1 = fila_w[7:0];

    reg [7:0] a1_tarde, w1_tarde;  // la fila 1 y la columna 1 entran un ciclo después
    always @(posedge clk) begin
        a1_tarde <= limpia ? 8'd0 : a1;
        w1_tarde <= w1;
    end

    // ----------------------------------------------------------- Matriz sistólica
    wire [7:0]  a00_01, a10_11;    // de un PE al de su derecha
    wire [7:0]  w00_10, w01_11;    // de un PE al de debajo
    wire [16:0] c00, c01, c10, c11;

    pe pe00 (.clk(clk), .limpia(limpia), .a(a0),       .w(w0),       .a_sal(a00_01), .w_sal(w00_10), .c(c00));
    pe pe01 (.clk(clk), .limpia(limpia), .a(a00_01),   .w(w1_tarde), .a_sal(),       .w_sal(w01_11), .c(c01));
    pe pe10 (.clk(clk), .limpia(limpia), .a(a1_tarde), .w(w00_10),   .a_sal(a10_11), .w_sal(),       .c(c10));
    pe pe11 (.clk(clk), .limpia(limpia), .a(a10_11),   .w(w01_11),   .a_sal(),       .w_sal(),       .c(c11));

    // --------------------------------------------------------- LED y visualizador
    reg [16:0] mostrado;
    always @(*) begin
        case (elegido)
            2'd0:    mostrado = c00;
            2'd1:    mostrado = c01;
            2'd2:    mostrado = c10;
            default: mostrado = c11;
        endcase
    end
    assign seg_val    = mostrado[15:0];
    assign led[3:0]   = 4'b0001 << estado;
    assign led[7:4]   = 4'b0001 << elegido;
    assign led[10:8]  = matriz;
    assign led[14:11] = 4'd0;
    assign led[15]    = mostrado[16];

    // -------------------------------------------------------------- Mapa de calor
    wire [5:0] px, py;
    wire [1:0] cuadrante;          // el dibujo repite la forma de la matriz: {fila, columna}
    assign px        = barrido[5:0];
    assign py        = barrido[11:6];
    assign cuadrante = {py[5], px[5]};

    // Basta con los 7 bits altos del resultado: 64 niveles y saturación.
    reg  [6:0] alto;
    wire [5:0] nivel;
    always @(*) begin
        case (cuadrante)
            2'd0:    alto = c00[16:10];
            2'd1:    alto = c01[16:10];
            2'd2:    alto = c10[16:10];
            default: alto = c11[16:10];
        endcase
    end
    assign nivel = alto[6] ? 6'd63 : alto[5:0];

    // Cuatro tramos de 16 niveles; en cada uno solo cambia un color primario.
    wire [3:0] sube, baja;
    assign sube = nivel[3:0];
    assign baja = ~nivel[3:0];
    reg [11:0] calor;
    always @(*) begin
        case (nivel[5:4])
            2'd0:    calor = {4'h0, sube, 4'hF};    // azul     -> cian
            2'd1:    calor = {4'h0, 4'hF, baja};    // cian     -> verde
            2'd2:    calor = {sube, 4'hF, 4'h0};    // verde    -> amarillo
            default: calor = {4'hF, baja, 4'h0};    // amarillo -> rojo
        endcase
    end

    // Marco de 2 píxeles alrededor de cada cuadrante de 32 x 32.
    wire en_marco;
    assign en_marco = (px[4:1] == 4'd0) || (px[4:1] == 4'd15) || (py[4:1] == 4'd0) || (py[4:1] == 4'd15);

    always @(posedge clk) begin
        vga_clear <= limpia;       // cada cálculo empieza con la pantalla en negro
        vga_we    <= (estado == PINTA);
        vga_x     <= px;
        vga_y     <= py;
        vga_rgb   <= !en_marco ? calor : (cuadrante == elegido) ? 12'hFFF : 12'h000;
    end

    // --------------------------------------------------------- Contenido inicial
    initial begin
        previo    = 5'd0;
        matriz    = 3'd0;
        elegido   = 2'd0;
        estado    = CARGA;
        paso      = 3'd0;
        barrido   = 12'd0;
        col_a     = 16'h0000;
        fila_w    = 16'h0000;
        a1_tarde  = 8'd0;
        w1_tarde  = 8'd0;
        vga_x     = 6'd0;
        vga_y     = 6'd0;
        vga_rgb   = 12'h000;
        vga_we    = 1'b0;
        vga_clear = 1'b0;

        mem_w[0] = {8'd180, 8'd60};                                         // W = | 180   60 |
        mem_w[1] = {8'd40,  8'd220};                                        //     |  40  220 |

        //          a10     a00                    a11     a01                A
        mem_a[0]  = {8'd0,   8'd255};  mem_a[1]  = {8'd255, 8'd0};        // | 255   0 |   0 255 |
        mem_a[2]  = {8'd255, 8'd0};    mem_a[3]  = {8'd0,   8'd255};      // |   0 255 | 255   0 |
        mem_a[4]  = {8'd128, 8'd255};  mem_a[5]  = {8'd128, 8'd255};      // | 255 255 | 128 128 |
        mem_a[6]  = {8'd50,  8'd200};  mem_a[7]  = {8'd25,  8'd100};      // | 200 100 |  50  25 |
        mem_a[8]  = {8'd64,  8'd255};  mem_a[9]  = {8'd32,  8'd128};      // | 255 128 |  64  32 |
        mem_a[10] = {8'd64,  8'd16};   mem_a[11] = {8'd128, 8'd32};       // |  16  32 |  64 128 |
        mem_a[12] = {8'd90,  8'd210};  mem_a[13] = {8'd240, 8'd15};       // | 210  15 |  90 240 |
        mem_a[14] = {8'd3,   8'd1};    mem_a[15] = {8'd4,   8'd2};        // |   1   2 |   3   4 |
    end
endmodule

// Elemento de proceso: multiplica, acumula y pasa los operandos a sus vecinos.
module pe (
    input  wire        clk,
    input  wire        limpia,
    input  wire [7:0]  a,          // llega por la izquierda
    input  wire [7:0]  w,          // llega por arriba
    output reg  [7:0]  a_sal,      // hacia la derecha
    output reg  [7:0]  w_sal,      // hacia abajo
    output reg  [16:0] c
);
    // Un registro entre el multiplicador y el sumador parte en dos el camino más largo.
    reg [15:0] producto;
    always @(posedge clk) begin
        w_sal <= w;
        if (limpia) begin
            a_sal    <= 8'd0;
            producto <= 16'd0;
            c        <= 17'd0;
        end else begin
            a_sal    <= a;
            producto <= a * w;
            c        <= c + producto;
        end
    end

    initial begin
        a_sal    = 8'd0;
        w_sal    = 8'd0;
        producto = 16'd0;
        c        = 17'd0;
    end
endmodule
