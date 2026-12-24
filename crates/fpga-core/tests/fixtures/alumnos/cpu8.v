// CPU de 8 bits con acumulador. Formato: [7:4] opcode [3:0] operando
module cpu8(input clk, input rst, input [7:0] in_port, output reg [7:0] out_port, output [3:0] pc_out, output halted);
  localparam NOP=4'h0, LDA=4'h1, ADD=4'h2, SUB=4'h3, STA=4'h4, LDI=4'h5, JMP=4'h6, JC=4'h7, JZ=4'h8, IN=4'h9, OUT=4'hE, HLT=4'hF;
  reg [7:0] ram [0:15];
  reg [7:0] A, B, IR;
  reg [3:0] PC;
  reg CF, ZF;
  reg [2:0] T;
  initial begin
    ram[0] = {IN, 4'd0};
    ram[1] = {ADD, 4'd14};
    ram[2] = {STA, 4'd15};
    ram[3] = {OUT, 4'd0};
    ram[4] = {SUB, 4'd14};
    ram[5] = {JZ, 4'd0};
    ram[6] = {LDA, 4'd15};
    ram[7] = {JMP, 4'd1};
    ram[14] = 8'd3;
  end
  assign pc_out = PC;
  assign halted = (IR[7:4] == HLT);
  always @(posedge clk) begin
    if (rst) begin
      PC <= 0; A <= 0; B <= 0; IR <= 0; CF <= 0; ZF <= 0; T <= 0; out_port <= 0;
    end else if (!halted) begin
      case (T)
        0: begin IR <= ram[PC]; PC <= PC + 1; T <= 1; end
        1: begin B <= ram[IR[3:0]]; T <= 2; end
        2: begin
          T <= 0;
          case (IR[7:4])
            LDA: A <= B;
            ADD: begin {CF, A} <= A + B; ZF <= (A + B) == 0; end
            SUB: begin {CF, A} <= A - B; ZF <= (A == B); end
            STA: ram[IR[3:0]] <= A;
            LDI: A <= IR[3:0];
            JMP: PC <= IR[3:0];
            JC:  if (CF) PC <= IR[3:0];
            JZ:  if (ZF) PC <= IR[3:0];
            IN:  A <= in_port;
            OUT: out_port <= A;
          endcase
        end
      endcase
    end
  end
endmodule
