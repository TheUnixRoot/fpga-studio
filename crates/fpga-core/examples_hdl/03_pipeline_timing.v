// ============================================================================
//  pipeline_timing : la misma suma con y sin segmentar (pipeline)
// ============================================================================
//  Cuatro sumadores de 8 bits en cascada calculan A + B + C + D + E, y el acarreo de
//  salida de cada uno entra como acarreo del siguiente. Por eso ninguna etapa puede
//  empezar por su bit 0 hasta que la anterior ha terminado su bit 7: el camino crítico
//  recorre las cuatro cadenas de acarreo completas, una detrás de otra.
//
//  Experimento: sintetiza, apunta la Fmax, cambia PIPELINED a 1 y vuelve a sintetizar.
//  Con registros entre los sumadores cada ciclo solo recorre UNA cadena y la frecuencia
//  máxima se multiplica, a cambio de más biestables y de 3 ciclos más de latencia:
//
//     PIPELINED = 0 : el resultado sale 2 flancos después de cambiar los interruptores
//     PIPELINED = 1 : el resultado sale 5 flancos después, pero entra un dato por ciclo
// ============================================================================
module pipeline_timing (
    input  wire        clk,
    input  wire [15:0] sw,
    output wire [8:0]  led,        // acarreo final y suma
    output wire [15:0] seg_val
);
    localparam PIPELINED = 0;

    // Registro de entrada. Los cinco operandos se forman con los 16 interruptores.
    reg [15:0] e0;
    always @(posedge clk) e0 <= sw;

    // Cada resultado lleva 9 bits: {acarreo, suma}.
    wire [8:0]  s1, s2, s3, s4;    // salida de cada sumador
    wire [8:0]  t1, t2, t3;        // suma parcial que ve la etapa siguiente
    wire [15:0] x1, x2, x3;        // entrada que ve la etapa siguiente

    // PIPELINED es constante: solo se construye una de las dos ramas.
    generate
        if (PIPELINED) begin : segmentado
            reg [8:0]  r1, r2, r3; // sumas parciales
            // Copias retrasadas de la entrada: cada etapa necesita SUS operandos en el
            // ciclo en que le llega la suma parcial.
            reg [15:0] e1, e2, e3;
            always @(posedge clk) begin
                r1 <= s1;
                r2 <= s2;
                r3 <= s3;
                e1 <= e0;
                e2 <= e1;
                e3 <= e2;
            end
            assign t1 = r1;
            assign t2 = r2;
            assign t3 = r3;
            assign x1 = e1;
            assign x2 = e2;
            assign x3 = e3;
        end else begin : directo
            assign t1 = s1;
            assign t2 = s2;
            assign t3 = s3;
            assign x1 = e0;
            assign x2 = e0;
            assign x3 = e0;
        end
    endgenerate

    sumador8 u1 (.a(e0[7:0]), .b(e0[15:8]),            .cin(1'b0),  .s(s1));
    sumador8 u2 (.a(t1[7:0]), .b({x1[3:0], x1[15:12]}), .cin(t1[8]), .s(s2));
    sumador8 u3 (.a(t2[7:0]), .b({x2[11:8], x2[7:4]}),  .cin(t2[8]), .s(s3));
    sumador8 u4 (.a(t3[7:0]), .b(x3[7:0] ^ x3[15:8]),   .cin(t3[8]), .s(s4));

    // Registro de salida.
    reg [8:0] resultado;
    always @(posedge clk) resultado <= s4;

    assign led     = resultado;
    assign seg_val = {7'b0, resultado};
endmodule

// Sumador de 8 bits con acarreo de entrada; s[8] es el acarreo de salida.
module sumador8 (
    input  wire [7:0] a,
    input  wire [7:0] b,
    input  wire       cin,
    output wire [8:0] s
);
    // El bit extra por la derecha (1 + cin) convierte cin en acarreo de entrada, de modo que
    // la herramienta infiere un único sumador en lugar de dos.
    wire [9:0] t;
    assign t = {1'b0, a, 1'b1} + {1'b0, b, cin};
    assign s = t[9:1];
endmodule
