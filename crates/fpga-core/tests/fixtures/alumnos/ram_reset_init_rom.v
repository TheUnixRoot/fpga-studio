module instr_mem(input clk, input rst, input [3:0] pc, input we, input [3:0] wa, input [7:0] wd, output reg [7:0] instr, output [7:0] dbg);
  reg [7:0] data_mem [0:15];
  reg [7:0] rom;
  assign dbg = data_mem[pc];
  integer f;
  always @(posedge clk) begin
    if (rst) begin
      data_mem[0] <= 8'h11; data_mem[1] <= 8'h22; data_mem[2] <= 8'h33;
      for (f = 3; f < 16; f = f + 1) data_mem[f] <= 8'h00;
    end else if (we) data_mem[wa] <= wd;
  end
  always @(*) case (pc)
    4'h0: rom = 8'hA0; 4'h1: rom = 8'hA1; 4'h2: rom = 8'h5A; 4'hF: rom = 8'hFF;
    default: rom = 8'h00;
  endcase
  always @(posedge clk) instr <= rom;
endmodule
