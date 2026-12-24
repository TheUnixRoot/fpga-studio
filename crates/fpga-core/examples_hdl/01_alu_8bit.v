// ============================================================================
//  alu_8bit : unidad aritmético-lógica de 8 bits, puramente combinacional
// ============================================================================
//  A = SW[7:0]     B = SW[15:8]     operación = BTN[2:0] (botones pulsados)
//
//    op   resultado                op   resultado
//    000  A + B                    100  A ^ B
//    001  A - B                    101  A << B[2:0]
//    010  A & B                    110  A >> B[2:0]
//    011  A | B                    111  1 si A < B (sin signo)
//
//  LED[7:0] = resultado, LED[8] = cero, LED[9] = negativo,
//  LED[10] = acarreo (en la resta vale 1 si NO hay préstamo), LED[11] = desbordamiento.
//  El visualizador muestra la operación en el primer dígito y el resultado en los dos últimos.
// ============================================================================
module alu_8bit (
    input  wire [7:0]  a,
    input  wire [7:0]  b,
    input  wire [2:0]  op,
    output wire [11:0] led,
    output wire [15:0] seg_val
);
    localparam OP_ADD = 3'd0;
    localparam OP_SUB = 3'd1;
    localparam OP_AND = 3'd2;
    localparam OP_OR  = 3'd3;
    localparam OP_XOR = 3'd4;
    localparam OP_SHL = 3'd5;
    localparam OP_SHR = 3'd6;
    localparam OP_LTU = 3'd7;

    // Un único sumador sirve para sumar, restar y comparar: a - b = a + ~b + 1.
    // El bit añadido por la derecha (1 + resta) genera ese "+ 1" como acarreo de entrada
    // y el añadido por la izquierda recoge el acarreo de salida.
    wire       resta;
    wire [7:0] b_mod;
    wire [9:0] suma;
    assign resta = (op == OP_SUB) || (op == OP_LTU);
    assign b_mod = b ^ {8{resta}};
    assign suma  = {1'b0, a, 1'b1} + {1'b0, b_mod, resta};

    reg [7:0] y;
    always @(*) begin
        case (op)
            OP_ADD:  y = suma[8:1];
            OP_SUB:  y = suma[8:1];
            OP_AND:  y = a & b;
            OP_OR:   y = a | b;
            OP_XOR:  y = a ^ b;
            OP_SHL:  y = a << b[2:0];
            OP_SHR:  y = a >> b[2:0];
            default: y = {7'b0, !suma[9]};     // hay préstamo: A < B
        endcase
    end

    // Los indicadores de acarreo y desbordamiento solo tienen sentido al sumar o restar.
    wire aritmetica, cero, negativo, acarreo, desborda;
    assign aritmetica = (op == OP_ADD) || (op == OP_SUB);
    assign cero       = (y == 8'h00);
    assign negativo   = y[7];
    assign acarreo    = aritmetica && suma[9];
    // Desborda si los dos sumandos tienen el mismo signo y el resultado el contrario.
    assign desborda   = aritmetica && (a[7] == b_mod[7]) && (suma[8] != a[7]);

    assign led     = {desborda, acarreo, negativo, cero, y};
    assign seg_val = {1'b0, op, 4'h0, y};
endmodule
