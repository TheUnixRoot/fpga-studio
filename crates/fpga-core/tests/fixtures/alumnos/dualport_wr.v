// dos escrituras por ciclo: banco superescalar de laboratorio
module regfile2w(input clk, input we1, we2, input [2:0] wa1, wa2, ra, input [3:0] wd1, wd2, output [3:0] rd);
  reg [3:0] r [7:0];
  integer i;
  initial for (i = 0; i < 8; i = i + 1) r[i] = i;
  always @(posedge clk) begin
    if (we1) r[wa1] <= wd1;
    if (we2) r[wa2] <= wd2;
  end
  assign rd = r[ra];
endmodule
