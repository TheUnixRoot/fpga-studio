// ============================================================================
//  vga_bouncing_box : una caja que rebota en la pantalla de 64 x 64
// ============================================================================
//  La pantalla solo admite UN píxel por ciclo de reloj, como el haz de un monitor. No hay
//  memoria de imagen: el circuito recorre los 4096 píxeles sin parar, de izquierda a derecha
//  y de arriba abajo, y calcula sobre la marcha de qué color es cada uno.
//
//     contador --> (px, py) --> ¿caja?, ¿sombra?, ¿fondo? --> color --> registro --> VGA
//
//  La caja solo se mueve al terminar un cuadro (cada 4096 ciclos), y es entonces cuando se
//  leen los mandos: así todos los cuadros son imágenes completas, sin cortes a mitad.
//
//    SW[1:0]  velocidad: 1, 2, 3 o 4 píxeles por cuadro
//    SW[3:2]  colores: noche, selva, brasas o mar
//    BTNC     devuelve la caja a su posición inicial
//
//  Visualizador: X de la caja en los dos primeros dígitos e Y en los dos últimos
//  (esquina superior izquierda, en hexadecimal). LED[4:0]: rebotes, en binario.
// ============================================================================
module vga_bouncing_box (
    input  wire        clk,
    input  wire        btnc,
    input  wire [3:0]  sw,
    output reg  [5:0]  vga_x,
    output reg  [5:0]  vga_y,
    output reg  [11:0] vga_rgb,    // {rojo, verde, azul}, 4 bits cada uno
    output reg         vga_we,
    output wire [5:0]  seg_x,
    output wire [5:0]  seg_y,
    output reg  [4:0]  led
);
    localparam ANCHO  = 14;        // tamaño de la caja, borde incluido
    localparam ALTO   = 10;
    localparam SOMBRA = 2;         // desplazamiento de la sombra, en los dos ejes

    // ------------------------------------------------------------------- Barrido
    reg  [11:0] barrido;           // {fila, columna} del píxel que se está calculando
    wire [5:0]  px, py;
    wire        fin_cuadro;
    assign px         = barrido[5:0];
    assign py         = barrido[11:6];
    assign fin_cuadro = &barrido;

    always @(posedge clk) barrido <= barrido + 12'd1;

    // -------------------------------------------------------------------- Mandos
    // Una pulsación breve queda memorizada hasta el final del cuadro.
    reg       reinicio;
    reg [1:0] tema;
    always @(posedge clk) begin
        reinicio <= btnc | (reinicio & ~fin_cuadro);
        if (fin_cuadro)
            tema <= sw[3:2];
    end

    // ---------------------------------------------------------------- Movimiento
    // Los dos ejes son iguales e independientes; solo cambia el tamaño de la caja.
    wire [5:0] caja_x, caja_y;
    wire       choca_x, choca_y;
    eje #(.TAM(ANCHO), .INICIO(6'd3)) eje_x (
        .clk(clk), .avanza(fin_cuadro), .reinicio(reinicio), .velocidad(sw[1:0]),
        .pos(caja_x), .choca(choca_x)
    );
    eje #(.TAM(ALTO), .INICIO(6'd20)) eje_y (
        .clk(clk), .avanza(fin_cuadro), .reinicio(reinicio), .velocidad(sw[1:0]),
        .pos(caja_y), .choca(choca_y)
    );

    always @(posedge clk)
        if (fin_cuadro)
            led <= reinicio ? 5'd0 : led + {4'd0, choca_x | choca_y};

    assign seg_x = caja_x;
    assign seg_y = caja_y;

    // --------------------------------------------------------------- Caja y sombra
    // Posición del píxel respecto a la caja, con signo: basta una resta por eje.
    wire signed [6:0] dx, dy;
    assign dx = {1'b0, px} - {1'b0, caja_x};
    assign dy = {1'b0, py} - {1'b0, caja_y};

    wire en_caja, en_borde, en_sombra;
    assign en_caja   = (dx >= 0) && (dx < ANCHO) && (dy >= 0) && (dy < ALTO);
    assign en_borde  = (dx == 0) || (dx == ANCHO - 1) || (dy == 0) || (dy == ALTO - 1);
    assign en_sombra = (dx >= SOMBRA) && (dx < ANCHO + SOMBRA) && (dy >= SOMBRA) && (dy < ALTO + SOMBRA);

    // --------------------------------------------------------------------- Fondo
    // Dos degradados suaves con un ajedrez de casillas de 8 x 8 superpuesto.
    wire       casilla;
    wire [3:0] rampa_x, rampa_y, base;
    assign casilla = px[3] ^ py[3];
    assign rampa_x = {1'b0, px[5:4], casilla};
    assign rampa_y = {1'b0, py[5:4], casilla};
    assign base    = {2'b01, casilla, 1'b0};

    // El tema decide qué degradado va a cada color primario y de qué color es la caja.
    reg [11:0] fondo, caja;
    always @(*) begin
        case (tema)
            2'd0:    begin fondo = {rampa_x, 4'h1, base};    caja = 12'hFC2; end  // noche
            2'd1:    begin fondo = {4'h1, base, rampa_x};    caja = 12'hF3A; end  // selva
            2'd2:    begin fondo = {base, rampa_y, 4'h1};    caja = 12'h3DF; end  // brasas
            default: begin fondo = {4'h0, rampa_y, base};    caja = 12'hF62; end  // mar
        endcase
    end

    // -------------------------------------------------------------------- Salida
    // Registrar la posición junto con el color garantiza que lleguen a la vez a la pantalla.
    always @(posedge clk) begin
        vga_we <= 1'b1;
        vga_x  <= px;
        vga_y  <= py;
        if (en_caja)
            vga_rgb <= en_borde ? 12'hFFF : caja;
        else if (en_sombra)
            vga_rgb <= {1'b0, fondo[11:9], 1'b0, fondo[7:5], 1'b0, fondo[3:1]};  // mitad de luz
        else
            vga_rgb <= fondo;
    end

    initial begin
        barrido  = 12'd0;
        reinicio = 1'b0;
        tema     = 2'd0;
        led      = 5'd0;
        vga_we   = 1'b0;           // en el primer ciclo aún no hay ningún píxel calculado
        vga_x    = 6'd0;
        vga_y    = 6'd0;
        vga_rgb  = 12'h000;
    end
endmodule

// Posición de la caja en un eje: avanza hasta tocar una pared y entonces cambia de sentido.
module eje #(
    parameter TAM    = 10,         // tamaño de la caja en este eje
    parameter INICIO = 6'd0
) (
    input  wire       clk,
    input  wire       avanza,      // vale 1 durante un ciclo por cuadro
    input  wire       reinicio,
    input  wire [1:0] velocidad,   // píxeles por cuadro, menos uno
    output reg  [5:0] pos,
    output wire       choca        // el próximo movimiento llega a una pared
);
    localparam MAXIMO = 64 - TAM;  // última posición en la que la caja cabe entera

    reg              atras;
    wire signed [7:0] paso, siguiente;
    assign paso      = {6'd0, velocidad} + 8'd1;
    assign siguiente = {2'b00, pos} + (atras ? -paso : paso);
    assign choca     = atras ? (siguiente <= 0) : (siguiente >= MAXIMO);

    always @(posedge clk) begin
        if (avanza) begin
            if (reinicio) begin
                pos   <= INICIO;
                atras <= 1'b0;
            end else if (choca) begin
                // Se pega a la pared aunque el paso completo la atravesara.
                pos   <= atras ? 6'd0 : MAXIMO;
                atras <= ~atras;
            end else begin
                pos <= siguiente[5:0];
            end
        end
    end

    initial begin
        pos   = INICIO;
        atras = 1'b0;
    end
endmodule
