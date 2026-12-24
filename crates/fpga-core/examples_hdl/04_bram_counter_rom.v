// ============================================================================
//  bram_counter_rom : un contador recorre una tabla guardada en memoria BRAM
// ============================================================================
//  La tabla tiene 64 patrones de 16 bits y se rellena en el bloque initial, así que
//  viaja dentro de la configuración de la FPGA: no hace falta lógica para generarla.
//
//    SW[1:0]  velocidad: avanza cada 1, 2, 4 u 8 ciclos
//    SW[2]    sentido: 0 = adelante, 1 = atrás
//    SW[3]    pausa
//
//  LED[15:0] muestra el patrón. En el visualizador, los dos primeros dígitos son la
//  dirección del contador y los dos últimos el byte bajo del patrón.
// ============================================================================
module bram_counter_rom (
    input  wire        clk,
    input  wire        rst,        // reset síncrono del contador
    input  wire [3:0]  sw,
    output wire [15:0] led,
    output wire [15:0] seg_val
);
    reg [15:0] tabla [0:63];

    // Divisor: 'avanza' vale 1 durante un ciclo de cada 1, 2, 4 u 8.
    reg [2:0] divisor;
    reg       avanza;
    always @(*) begin
        case (sw[1:0])
            2'd0:    avanza = 1'b1;
            2'd1:    avanza = divisor[0];
            2'd2:    avanza = &divisor[1:0];
            default: avanza = &divisor[2:0];
        endcase
    end

    reg [5:0] dir;
    always @(posedge clk) begin
        if (rst) begin
            divisor <= 3'd0;
            dir     <= 6'd0;
        end else if (!sw[3]) begin
            divisor <= divisor + 3'd1;
            if (avanza)
                // Un solo sumador: sumar 6'h3F equivale a restar 1.
                dir <= dir + (sw[2] ? 6'h3F : 6'h01);
        end
    end

    // Lectura síncrona: el patrón aparece un ciclo después que su dirección. Este registro
    // es el que ya lleva dentro el bloque BRAM, no gasta biestables de la FPGA.
    reg [15:0] patron;
    always @(posedge clk) patron <= tabla[dir];

    assign led     = patron;
    assign seg_val = {2'b00, dir, patron[7:0]};

    integer i;
    initial begin
        divisor = 3'd0;
        dir     = 6'd0;
        patron  = 16'h0000;
        for (i = 0; i < 16; i = i + 1) begin
            tabla[i]      = 16'h0001 << i;                          // un punto que sube...
            tabla[16 + i] = 16'h8000 >> i;                          // ...y que baja
            tabla[32 + i] = 16'hFFFF >> (15 - i);                   // barra que se llena
        end
        for (i = 0; i < 8; i = i + 1)
            tabla[48 + i] = (16'h0080 >> i) | (16'h0100 << i);      // del centro a los bordes
        for (i = 56; i < 64; i = i + 2) begin
            tabla[i]     = 16'hAAAA;                                // parpadeo alterno
            tabla[i + 1] = 16'h5555;
        end
    end
endmodule
