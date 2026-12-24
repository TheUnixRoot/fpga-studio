// ============================================================================
//  mini_arm32 : procesador monociclo con un subconjunto real de ARM (A32)
// ============================================================================
//  Instrucciones:  ADD SUB AND ORR MOV CMP    (con registro o inmediato de 8 bits)
//                  LDR STR                    ([rn, #+/-inm12], palabras alineadas)
//                  B
//  Todas son condicionales: EQ NE MI PL AL. El sufijo S (y CMP) actualiza N y Z;
//  no existen los indicadores C y V, así que MI/PL tras CMP comparan el signo de la
//  resta. Cualquier otra codificación (desplazamientos, inmediatos rotados, otras
//  condiciones...) se ejecuta como NOP.
//
//  r15 es el contador de programa: leerlo da la dirección de la instrucción + 8 y
//  escribirlo (p. ej. MOV pc, lr) salta. pc tiene 10 bits, los justos para las 256
//  palabras de imem; se extiende con ceros al leerlo como r15.
//
//  Mapa de memoria de datos:
//      0x000 - 0x3FF   dmem, 256 palabras (el mapa se repite cada 1 KiB)
//      0x0F0 - 0x0FF   entrada/salida; tapa a dmem en esas direcciones
//           LDR de 0xF0 -> interruptores       STR en 0xFC -> LED y visualizador
//
//  Las tres memorias tienen lectura asíncrona y escritura síncrona, con un máximo de
//  2 lecturas + 1 escritura: cada una ocupa exactamente un bloque BRAM.
// ============================================================================
module mini_arm32 (
    input  wire        clk,
    input  wire        rst,        // reset síncrono: pc = 0
    input  wire [15:0] sw,
    output wire [15:0] led,
    output wire [15:0] seg_val
);
    reg [31:0] imem [0:255];       // programa
    reg [31:0] regs [0:15];        // banco de registros (r15 no se usa: es pc)
    reg [31:0] dmem [0:255];       // datos

    reg [9:0]  pc;
    reg        n, z;               // indicadores: negativo y cero
    reg [15:0] salida;

    // ------------------------------------------------------------------ Búsqueda
    wire [31:0] instr;
    assign instr = imem[pc[9:2]];

    // ------------------------------------------------------------ Decodificación
    wire [3:0] rn, rd, rm;
    wire       inmediato, sufijo_s;
    assign inmediato = instr[25];
    assign sufijo_s  = instr[20];
    assign rn        = instr[19:16];
    assign rd        = instr[15:12];
    assign rm        = instr[3:0];

    reg cumple;                    // ¿se cumple la condición de la instrucción?
    always @(*)
        case (instr[31:28])
            4'b0000: cumple = z;          // EQ
            4'b0001: cumple = !z;         // NE
            4'b0100: cumple = n;          // MI
            4'b0101: cumple = !n;         // PL
            4'b1110: cumple = 1'b1;       // AL
            default: cumple = 1'b0;
        endcase

    // Instrucciones de proceso de datos: sin desplazamiento ni rotación.
    wire dp_valida;
    assign dp_valida = (instr[27:26] == 2'b00) && (instr[11:8] == 4'h0) &&
                       (inmediato || (instr[7:4] == 4'h0));

    localparam ALU_SUMA = 2'd0;    // también la resta, según 'resta'
    localparam ALU_AND  = 2'd1;
    localparam ALU_ORR  = 2'd2;
    localparam ALU_MOV  = 2'd3;

    reg       esc_dp;              // el resultado de la ALU se escribe en rd
    reg       es_cmp;
    reg       resta_dp;
    reg [1:0] alu_op;
    always @(*) begin
        esc_dp   = 1'b0;
        es_cmp   = 1'b0;
        resta_dp = 1'b0;
        alu_op   = ALU_SUMA;
        case (instr[24:21])
            4'b0000: begin esc_dp = 1'b1; alu_op = ALU_AND; end     // AND
            4'b0010: begin esc_dp = 1'b1; resta_dp = 1'b1; end      // SUB
            4'b0100: esc_dp = 1'b1;                                 // ADD
            4'b1010: begin es_cmp = 1'b1; resta_dp = 1'b1; end      // CMP
            4'b1100: begin esc_dp = 1'b1; alu_op = ALU_ORR; end     // ORR
            4'b1101: begin esc_dp = 1'b1; alu_op = ALU_MOV; end     // MOV
            default: ;
        endcase
    end

    wire es_mem, es_ldr, es_str, es_b;
    assign es_mem = (instr[27:24] == 4'b0101) && (instr[22:21] == 2'b00);
    assign es_ldr = es_mem && instr[20];
    assign es_str = es_mem && !instr[20];
    assign es_b   = (instr[27:24] == 4'b1010) && cumple;

    // ------------------------------------------------------- Registros y operandos
    // El segundo puerto lee rm, o el dato que se va a guardar (rd) si es un STR.
    wire [9:0]  pc_mas_8;
    wire [3:0]  dir_2;
    wire [31:0] val_1, val_2;
    reg  [31:0] op_b;
    assign pc_mas_8 = {pc[9:2] + 8'd2, 2'b00};
    assign dir_2    = es_mem ? rd : rm;
    assign val_1    = (rn == 4'd15) ? {22'b0, pc_mas_8} : regs[rn];
    assign val_2    = (dir_2 == 4'd15) ? {22'b0, pc_mas_8} : regs[dir_2];
    always @(*)
        if (es_mem)
            op_b = {20'b0, instr[11:0]};
        else if (inmediato)
            op_b = {24'b0, instr[7:0]};
        else
            op_b = val_2;

    // ------------------------------------------------------------------------ ALU
    // Un único sumador para ADD, SUB, CMP y las direcciones de LDR/STR:
    // a - b = a + ~b + 1. El bit extra por la derecha genera ese acarreo de entrada.
    wire        resta;
    wire [32:0] sumador;
    wire [31:0] suma;
    assign resta   = es_mem ? !instr[23] : resta_dp;
    assign sumador = {val_1, 1'b1} + {op_b ^ {32{resta}}, resta};
    assign suma    = sumador[32:1];

    reg [31:0] alu;
    always @(*)
        case (alu_op)
            ALU_SUMA: alu = suma;
            ALU_AND:  alu = val_1 & op_b;
            ALU_ORR:  alu = val_1 | op_b;
            default:  alu = op_b;
        endcase

    // ------------------------------------------------- Memoria de datos y periféricos
    wire        es_io, escribe;
    wire [31:0] dato_mem, dato_esc;
    assign es_io    = (suma[9:4] == 6'h0F);
    assign dato_mem = es_io ? {16'b0, sw} : dmem[suma[9:2]];
    assign dato_esc = es_mem ? dato_mem : alu;
    assign escribe  = cumple && (es_ldr || (dp_valida && esc_dp));

    always @(posedge clk) begin
        if (es_str && cumple && !es_io && !rst)
            dmem[suma[9:2]] <= val_2;
    end

    always @(posedge clk) begin
        if (escribe && (rd != 4'd15) && !rst)
            regs[rd] <= dato_esc;
    end

    always @(posedge clk) begin
        if (rst)
            salida <= 16'h0000;
        else if (es_str && cumple && es_io && (suma[3:2] == 2'b11))
            salida <= val_2[15:0];
    end

    // Indicadores: los cambian CMP y las instrucciones con sufijo S.
    always @(posedge clk) begin
        if (rst) begin
            n <= 1'b0;
            z <= 1'b0;
        end else if (cumple && dp_valida && sufijo_s && (esc_dp || es_cmp)) begin
            n <= alu[31];
            z <= (alu == 32'd0);
        end
    end

    // -------------------------------------------------------- Contador de programa
    // Destino de un salto = pc + 8 + desplazamiento*4. Sin salto se suma -1 palabra a
    // pc + 8, que da pc + 4: así basta un sumador.
    wire [7:0] sig_pc;
    assign sig_pc = pc_mas_8[9:2] + (instr[7:0] | {8{!es_b}});

    always @(posedge clk) begin
        if (rst)
            pc <= 10'd0;
        else if (escribe && (rd == 4'd15))
            pc <= {dato_esc[9:2], 2'b00};
        else
            pc <= {sig_pc, 2'b00};
    end

    assign led     = salida;
    assign seg_val = salida;

    // --------------------------------------------------------- Contenido inicial
    integer i;
    initial begin
        pc     = 10'd0;
        n      = 1'b0;
        z      = 1'b0;
        salida = 16'h0000;
        for (i = 0; i < 16; i = i + 1)
            regs[i] = 32'h0000_0000;
        for (i = 0; i < 256; i = i + 1) begin
            imem[i] = 32'hE1A0_0000;     // NOP (MOV r0, r0)
            dmem[i] = 32'h0000_0000;
        end
        // Sucesión de Fibonacci: guarda F(0)..F(20) en dmem y muestra cada término.
        imem[0]  = 32'hE3A0_0000;  // MOV r0, #0                  | a = F(0)
        imem[1]  = 32'hE3A0_1001;  // MOV r1, #1                  | b = F(1)
        imem[2]  = 32'hE3A0_2000;  // MOV r2, #0                  | dirección de escritura
        imem[3]  = 32'hE3A0_3015;  // MOV r3, #21                 | términos que faltan
        imem[4]  = 32'hE3A0_60FC;  // MOV r6, #0xFC               | registro de salida
        imem[5]  = 32'hE582_0000;  // bucle: STR r0, [r2]         | dmem[i] = a
        imem[6]  = 32'hE586_0000;  // STR r0, [r6]                | muestra a
        imem[7]  = 32'hE080_4001;  // ADD r4, r0, r1              | siguiente = a + b
        imem[8]  = 32'hE1A0_0001;  // MOV r0, r1                  | a = b
        imem[9]  = 32'hE1A0_1004;  // MOV r1, r4                  | b = siguiente
        imem[10] = 32'hE282_2004;  // ADD r2, r2, #4
        imem[11] = 32'hE253_3001;  // SUBS r3, r3, #1             | actualiza el indicador Z
        imem[12] = 32'h1AFF_FFF7;  // BNE bucle
        imem[13] = 32'hEAFF_FFFE;  // fin: B fin                  | programa terminado
    end
endmodule
