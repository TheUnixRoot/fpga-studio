// ============================================================================
//  mini_mips32 : procesador MIPS32 monociclo (una instrucción por ciclo)
// ============================================================================
//  Instrucciones:  ADD SUB AND OR SLT   (tipo R)
//                  ADDI LW SW BEQ BNE   (tipo I)
//                  J                    (tipo J)      NOP = 32'h00000000
//  Cualquier otra codificación se ejecuta como NOP. No hay excepciones: ADD, SUB y
//  ADDI ignoran el desbordamiento. No hay "delay slot": un salto tomado actúa ya
//  en el ciclo siguiente.
//
//  pc tiene 10 bits, los justos para las 256 palabras de imem: los bits superiores de
//  un MIPS32 completo no tendrían efecto alguno y la síntesis los eliminaría.
//
//  Mapa de memoria de datos (LW/SW, siempre palabras alineadas):
//      0x000 - 0x3FF   dmem, 256 palabras (el mapa se repite cada 1 KiB)
//      0x0F0 - 0x0FF   entrada/salida; tapa a dmem en esas direcciones
//           LW de 0xF0 -> interruptores        SW en 0xFC -> LED y visualizador
//
//  Las tres memorias tienen lectura asíncrona y escritura síncrona, con un máximo de
//  2 lecturas + 1 escritura: cada una ocupa exactamente un bloque BRAM.
// ============================================================================
module mini_mips32 (
    input  wire        clk,
    input  wire        rst,        // reset síncrono: pc = 0
    input  wire [15:0] sw,
    output wire [15:0] led,
    output wire [15:0] seg_val
);
    reg [31:0] imem [0:255];       // programa
    reg [31:0] regs [0:31];        // banco de registros
    reg [31:0] dmem [0:255];       // datos

    reg [9:0]  pc;
    reg [15:0] salida;

    // ------------------------------------------------------------------ Búsqueda
    wire [31:0] instr;
    assign instr = imem[pc[9:2]];

    // ------------------------------------------------------------ Decodificación
    wire [5:0]  opcode;
    wire [4:0]  rs, rt, rd;
    wire [5:0]  funct;
    wire [31:0] inm;               // inmediato de 16 bits con extensión de signo
    assign opcode = instr[31:26];
    assign rs     = instr[25:21];
    assign rt     = instr[20:16];
    assign rd     = instr[15:11];
    assign funct  = instr[5:0];
    assign inm    = {{16{instr[15]}}, instr[15:0]};

    localparam OP_R    = 6'h00;
    localparam OP_J    = 6'h02;
    localparam OP_BEQ  = 6'h04;
    localparam OP_BNE  = 6'h05;
    localparam OP_ADDI = 6'h08;
    localparam OP_LW   = 6'h23;
    localparam OP_SW   = 6'h2B;

    localparam ALU_SUMA = 2'd0;    // también la resta, según 'resta'
    localparam ALU_AND  = 2'd1;
    localparam ALU_OR   = 2'd2;
    localparam ALU_SLT  = 2'd3;

    reg       esc_reg;             // escribe en el banco de registros
    reg       usa_inm;             // el 2.º operando es el inmediato (y el destino, rt)
    reg       resta;
    reg       es_lw, es_sw, es_beq, es_bne, es_j;
    reg [1:0] alu_op;

    always @(*) begin
        // Valores por defecto: así ninguna señal queda sin asignar (no hay latches).
        esc_reg = 1'b0;
        usa_inm = 1'b0;
        resta   = 1'b0;
        es_lw   = 1'b0;
        es_sw   = 1'b0;
        es_beq  = 1'b0;
        es_bne  = 1'b0;
        es_j    = 1'b0;
        alu_op  = ALU_SUMA;
        case (opcode)
            OP_R:
                case (funct)
                    6'h20: esc_reg = 1'b1;                                         // ADD
                    6'h22: begin esc_reg = 1'b1; resta = 1'b1; end                 // SUB
                    6'h24: begin esc_reg = 1'b1; alu_op = ALU_AND; end             // AND
                    6'h25: begin esc_reg = 1'b1; alu_op = ALU_OR; end              // OR
                    6'h2A: begin esc_reg = 1'b1; resta = 1'b1; alu_op = ALU_SLT; end // SLT
                    default: ;
                endcase
            OP_ADDI: begin usa_inm = 1'b1; esc_reg = 1'b1; end
            OP_LW:   begin usa_inm = 1'b1; esc_reg = 1'b1; es_lw = 1'b1; end
            OP_SW:   begin usa_inm = 1'b1; es_sw = 1'b1; end
            OP_BEQ:  es_beq = 1'b1;
            OP_BNE:  es_bne = 1'b1;
            OP_J:    es_j = 1'b1;
            default: ;
        endcase
    end

    // ------------------------------------------------------- Registros y operandos
    // regs[0] nunca se escribe, así que siempre se lee 0.
    wire [31:0] val_rs, val_rt, op_b;
    assign val_rs = regs[rs];
    assign val_rt = regs[rt];
    assign op_b   = usa_inm ? inm : val_rt;

    // ------------------------------------------------------------------------ ALU
    // Un único sumador para ADD, SUB, ADDI, SLT y las direcciones de LW/SW:
    // a - b = a + ~b + 1. El bit extra por la derecha genera ese acarreo de entrada.
    wire [32:0] sumador;
    wire [31:0] suma;
    wire        menor;
    assign sumador = {val_rs, 1'b1} + {op_b ^ {32{resta}}, resta};
    assign suma    = sumador[32:1];
    // Con signos distintos es menor el negativo; con signos iguales manda la resta.
    assign menor   = (val_rs[31] ^ op_b[31]) ? val_rs[31] : suma[31];

    reg [31:0] alu;
    always @(*)
        case (alu_op)
            ALU_SUMA: alu = suma;
            ALU_AND:  alu = val_rs & op_b;
            ALU_OR:   alu = val_rs | op_b;
            default:  alu = {31'b0, menor};
        endcase

    // ------------------------------------------------- Memoria de datos y periféricos
    wire        es_io;
    wire [31:0] dato_mem;
    wire [31:0] dato_esc;
    wire [4:0]  reg_dest;
    assign es_io    = (suma[9:4] == 6'h0F);
    assign dato_mem = es_io ? {16'b0, sw} : dmem[suma[9:2]];
    assign dato_esc = es_lw ? dato_mem : alu;
    assign reg_dest = usa_inm ? rt : rd;

    always @(posedge clk) begin
        if (es_sw && !es_io && !rst)
            dmem[suma[9:2]] <= val_rt;
    end

    always @(posedge clk) begin
        if (esc_reg && (reg_dest != 5'd0) && !rst)
            regs[reg_dest] <= dato_esc;
    end

    always @(posedge clk) begin
        if (rst)
            salida <= 16'h0000;
        else if (es_sw && es_io && (suma[3:2] == 2'b11))
            salida <= val_rt[15:0];
    end

    // -------------------------------------------------------- Contador de programa
    // Siguiente = pc + 4, o pc + 4 + inm*4 si se toma el salto condicional. Se usa un
    // solo sumador (en palabras) cuyo acarreo de entrada aporta el "+1".
    wire       iguales, salta;
    wire [8:0] sig_pc;
    assign iguales = (val_rs == val_rt);
    assign salta   = (es_beq && iguales) || (es_bne && !iguales);
    assign sig_pc  = {pc[9:2], 1'b1} + {inm[7:0] & {8{salta}}, 1'b1};

    always @(posedge clk) begin
        if (rst)
            pc <= 10'd0;
        else if (es_j)
            pc <= {instr[7:0], 2'b00};
        else
            pc <= {sig_pc[8:1], 2'b00};
    end

    assign led     = salida;
    assign seg_val = salida;

    // --------------------------------------------------------- Contenido inicial
    integer i;
    initial begin
        pc     = 10'd0;
        salida = 16'h0000;
        for (i = 0; i < 32; i = i + 1)
            regs[i] = 32'h0000_0000;
        for (i = 0; i < 256; i = i + 1) begin
            imem[i] = 32'h0000_0000;     // NOP
            dmem[i] = 32'h0000_0000;
        end
        // Sucesión de Fibonacci: guarda F(0)..F(20) en dmem y muestra cada término.
        imem[0]  = 32'h2008_0000;  // addi $t0, $zero, 0          | a = F(0)
        imem[1]  = 32'h2009_0001;  // addi $t1, $zero, 1          | b = F(1)
        imem[2]  = 32'h200A_0000;  // addi $t2, $zero, 0          | dirección de escritura
        imem[3]  = 32'h200B_0015;  // addi $t3, $zero, 21         | términos que faltan
        imem[4]  = 32'hAD48_0000;  // bucle: sw $t0, 0($t2)       | dmem[i] = a
        imem[5]  = 32'hAC08_00FC;  // sw $t0, 0xFC($zero)         | muestra a
        imem[6]  = 32'h0109_6020;  // add $t4, $t0, $t1           | siguiente = a + b
        imem[7]  = 32'h0120_4020;  // add $t0, $t1, $zero         | a = b
        imem[8]  = 32'h0180_4820;  // add $t1, $t4, $zero         | b = siguiente
        imem[9]  = 32'h214A_0004;  // addi $t2, $t2, 4
        imem[10] = 32'h216B_FFFF;  // addi $t3, $t3, -1
        imem[11] = 32'h1560_FFF8;  // bne $t3, $zero, bucle
        imem[12] = 32'h0800_000C;  // fin: j fin                  | programa terminado
    end
endmodule
