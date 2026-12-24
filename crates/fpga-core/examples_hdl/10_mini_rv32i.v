// ============================================================================
//  mini_rv32i : procesador RISC-V (RV32I) monociclo, una instrucción por ciclo
// ============================================================================
//  Instrucciones:  ADD SUB AND OR SLT   (tipo R)
//                  ADDI LW JALR         (tipo I)
//                  SW                   (tipo S)
//                  BEQ BNE              (tipo B)
//                  LUI                  (tipo U)
//                  JAL                  (tipo J)      NOP = ADDI x0, x0, 0
//  Las codificaciones son las oficiales de RV32I. Cualquier otra se ejecuta como NOP:
//  no hay excepciones, y ADD, SUB y ADDI ignoran el desbordamiento.
//
//  RISC-V reparte los bits de cada inmediato para que rs1, rs2, rd y el signo (bit 31)
//  estén siempre en el mismo sitio: así decodificar cuesta muy pocas LUT.
//
//  pc tiene 10 bits, los justos para las 256 palabras de imem. Sus 2 bits bajos valen
//  siempre 0: los de un destino de salto se ignoran. JAL y JALR guardan pc + 4 en rd,
//  extendido con ceros.
//
//  Mapa de memoria de datos (LW/SW, siempre palabras alineadas):
//      0x000 - 0x3FF   dmem, 256 palabras (el mapa se repite cada 1 KiB)
//      0x0F0 - 0x0FF   entrada/salida; tapa a dmem en esas direcciones
//           LW de 0xF0 -> interruptores        SW en 0xFC -> LED y visualizador
//                                              SW en 0xF8 -> píxel de la pantalla VGA:
//                                                 {8'b0, y[5:0], x[5:0], rgb[11:0]}
//
//  Las tres memorias tienen lectura asíncrona y escritura síncrona, con un máximo de
//  2 lecturas + 1 escritura: cada una ocupa exactamente un bloque BRAM.
// ============================================================================
module mini_rv32i (
    input  wire        clk,
    input  wire        rst,        // reset síncrono: pc = 0
    input  wire [15:0] sw,
    output wire [15:0] led,
    output wire [15:0] seg_val,
    output wire [5:0]  vga_x,      // píxel: se pinta en el flanco en que vga_we = 1
    output wire [5:0]  vga_y,
    output wire [11:0] vga_rgb,
    output wire        vga_we
);
    reg [31:0] imem [0:255];       // programa
    reg [31:0] regs [0:31];        // banco de registros
    reg [31:0] dmem [0:255];       // datos

    reg [9:0]  pc;
    reg [15:0] salida;
    reg [23:0] pixel;
    reg        pixel_we;

    // ------------------------------------------------------------------ Búsqueda
    wire [31:0] instr;
    assign instr = imem[pc[9:2]];

    // ------------------------------------------------------------ Decodificación
    wire [6:0]  opcode, funct7;
    wire [4:0]  rs1, rs2, rd;
    wire [2:0]  funct3;
    wire [31:0] inm_i, inm_s;      // inmediatos de 12 bits con extensión de signo
    wire [7:0]  inm_b, inm_j;      // saltos, en palabras: solo los bits [9:2] que usa pc
    assign opcode = instr[6:0];
    assign rd     = instr[11:7];
    assign funct3 = instr[14:12];
    assign rs1    = instr[19:15];
    assign rs2    = instr[24:20];
    assign funct7 = instr[31:25];
    assign inm_i  = {{20{instr[31]}}, instr[31:20]};
    assign inm_s  = {{20{instr[31]}}, instr[31:25], instr[11:7]};
    assign inm_b  = {instr[29:25], instr[11:9]};
    assign inm_j  = instr[29:22];

    localparam OP_LW   = 7'b0000011;
    localparam OP_ADDI = 7'b0010011;
    localparam OP_SW   = 7'b0100011;
    localparam OP_R    = 7'b0110011;
    localparam OP_LUI  = 7'b0110111;
    localparam OP_B    = 7'b1100011;
    localparam OP_JALR = 7'b1100111;
    localparam OP_JAL  = 7'b1101111;

    // Qué se escribe en rd. A cero, no se suma nada: las fuentes se combinan con OR.
    reg esc_reg;
    reg da_suma, da_and, da_or, da_slt;
    reg resta;
    reg usa_inm;                   // el 2.º operando es un inmediato
    reg es_lw, es_sw, es_beq, es_bne, es_lui, es_jal, es_jalr;

    always @(*) begin
        // Valores por defecto: así ninguna señal queda sin asignar (no hay latches).
        {da_suma, da_and, da_or, da_slt, resta} = 5'b0;
        {es_lw, es_sw, es_beq, es_bne, es_lui, es_jal, es_jalr} = 7'b0;
        usa_inm = 1'b0;
        esc_reg = 1'b0;
        case (opcode)
            OP_R:
                case ({funct7, funct3})
                    {7'h00, 3'b000}: begin esc_reg = 1'b1; da_suma = 1'b1; end                // ADD
                    {7'h20, 3'b000}: begin esc_reg = 1'b1; da_suma = 1'b1; resta = 1'b1; end  // SUB
                    {7'h00, 3'b010}: begin esc_reg = 1'b1; da_slt = 1'b1; resta = 1'b1; end   // SLT
                    {7'h00, 3'b110}: begin esc_reg = 1'b1; da_or = 1'b1; end                  // OR
                    {7'h00, 3'b111}: begin esc_reg = 1'b1; da_and = 1'b1; end                 // AND
                    default: ;
                endcase
            OP_ADDI: if (funct3 == 3'b000) begin usa_inm = 1'b1; esc_reg = 1'b1; da_suma = 1'b1; end
            OP_LW:   if (funct3 == 3'b010) begin usa_inm = 1'b1; esc_reg = 1'b1; es_lw = 1'b1; end
            OP_JALR: if (funct3 == 3'b000) begin usa_inm = 1'b1; esc_reg = 1'b1; es_jalr = 1'b1; end
            OP_SW:   if (funct3 == 3'b010) begin usa_inm = 1'b1; es_sw = 1'b1; end
            OP_B:    begin es_beq = (funct3 == 3'b000); es_bne = (funct3 == 3'b001); end
            OP_LUI:  begin esc_reg = 1'b1; es_lui = 1'b1; end
            OP_JAL:  begin esc_reg = 1'b1; es_jal = 1'b1; end
            default: ;
        endcase
    end

    // ------------------------------------------------------- Registros y operandos
    // regs[0] nunca se escribe, así que x0 siempre se lee como 0.
    wire [31:0] val_rs1, val_rs2, op_b;
    assign val_rs1 = regs[rs1];
    assign val_rs2 = regs[rs2];
    assign op_b    = es_sw ? inm_s : usa_inm ? inm_i : val_rs2;

    // ------------------------------------------------------------------------ ALU
    // Un único sumador para ADD, SUB, ADDI, SLT, JALR y las direcciones de LW/SW:
    // a - b = a + ~b + 1. El bit extra por la derecha genera ese acarreo de entrada.
    wire [32:0] sumador;
    wire [31:0] suma;
    wire        menor;
    assign sumador = {val_rs1, 1'b1} + {op_b ^ {32{resta}}, resta};
    assign suma    = sumador[32:1];
    // Con signos distintos es menor el negativo; con signos iguales manda la resta.
    assign menor   = (val_rs1[31] ^ op_b[31]) ? val_rs1[31] : suma[31];

    // ------------------------------------------------- Memoria de datos y periféricos
    wire        es_io;
    wire [31:0] dato_mem;
    assign es_io    = (suma[9:4] == 6'h0F);
    assign dato_mem = es_io ? {16'b0, sw} : dmem[suma[9:2]];

    always @(posedge clk) begin
        if (es_sw && !es_io && !rst)
            dmem[suma[9:2]] <= val_rs2;
    end

    always @(posedge clk) begin
        if (rst)
            salida <= 16'h0000;
        else if (es_sw && es_io && (suma[3:2] == 2'b11))
            salida <= val_rs2[15:0];
    end

    // El píxel sale por biestables: la pantalla no alarga el camino crítico. pixel puede
    // cambiar siempre (sin multiplexor de retención), porque solo cuenta con pixel_we.
    always @(posedge clk) begin
        pixel    <= val_rs2[23:0];
        pixel_we <= es_sw && es_io && (suma[3:2] == 2'b10) && !rst;
    end

    // -------------------------------------------------------- Contador de programa
    wire       iguales, salta;
    wire [7:0] pc_mas_1, destino;  // en palabras
    assign iguales  = (val_rs1 == val_rs2);
    assign salta    = es_jal || (es_beq && iguales) || (es_bne && !iguales);
    assign pc_mas_1 = pc[9:2] + 8'd1;
    assign destino  = pc[9:2] + (es_jal ? inm_j : inm_b);

    always @(posedge clk) begin
        if (rst)
            pc <= 10'd0;
        else if (es_jalr)
            pc <= {suma[9:2], 2'b00};
        else
            pc <= {salta ? destino : pc_mas_1, 2'b00};
    end

    // ------------------------------------------------------- Escritura en registros
    wire [31:0] dato_esc;
    assign dato_esc = ({32{da_suma}} & suma)
                    | ({32{da_and}} & val_rs1 & val_rs2)
                    | ({32{da_or}} & (val_rs1 | val_rs2))
                    | {31'b0, da_slt & menor}
                    | ({32{es_lw}} & dato_mem)
                    | ({32{es_lui}} & {instr[31:12], 12'b0})
                    | ({32{es_jal | es_jalr}} & {22'b0, pc_mas_1, 2'b00});

    always @(posedge clk) begin
        if (esc_reg && (rd != 5'd0) && !rst)
            regs[rd] <= dato_esc;
    end

    assign led     = salida;
    assign seg_val = salida;
    assign vga_y   = pixel[23:18];
    assign vga_x   = pixel[17:12];
    assign vga_rgb = pixel[11:0];
    assign vga_we  = pixel_we;

    // --------------------------------------------------------- Contenido inicial
    integer i;
    initial begin
        pc       = 10'd0;
        salida   = 16'h0000;
        pixel    = 24'h00_0000;
        pixel_we = 1'b0;
        for (i = 0; i < 32; i = i + 1)
            regs[i] = 32'h0000_0000;
        for (i = 0; i < 256; i = i + 1) begin
            imem[i] = 32'h0000_0013;     // NOP
            dmem[i] = 32'h0000_0000;
        end
        // Sucesión de Fibonacci: guarda F(0)..F(20) en dmem y muestra cada término.
        imem[0]  = 32'h0000_0293;  // addi t0, zero, 0            | a = F(0)
        imem[1]  = 32'h0010_0313;  // addi t1, zero, 1            | b = F(1)
        imem[2]  = 32'h0000_0393;  // addi t2, zero, 0            | dirección de escritura
        imem[3]  = 32'h0150_0E13;  // addi t3, zero, 21           | términos que faltan
        imem[4]  = 32'h0053_A023;  // bucle: sw t0, 0(t2)         | dmem[i] = a
        imem[5]  = 32'h0E50_2E23;  // sw t0, 0xFC(zero)           | muestra a
        imem[6]  = 32'h0062_8EB3;  // add t4, t0, t1              | siguiente = a + b
        imem[7]  = 32'h0003_0293;  // addi t0, t1, 0              | a = b
        imem[8]  = 32'h000E_8313;  // addi t1, t4, 0              | b = siguiente
        imem[9]  = 32'h0043_8393;  // addi t2, t2, 4
        imem[10] = 32'hFFFE_0E13;  // addi t3, t3, -1
        imem[11] = 32'hFE0E_12E3;  // bne t3, zero, bucle
        imem[12] = 32'h0000_006F;  // fin: jal zero, fin          | programa terminado
    end
endmodule
