// Jerarquía de tres niveles sin aplanar.
module bitcell(input clk, input rst, input t, output reg q, output co);
  assign co = t & q;
  always @(posedge clk) if (rst) q <= 0; else q <= q ^ t;
endmodule
module cnt2(input clk, input rst, input ci, output [1:0] q, output co);
  wire m;
  bitcell b0(.clk(clk), .rst(rst), .t(ci), .q(q[0]), .co(m));
  bitcell b1(.clk(clk), .rst(rst), .t(m), .q(q[1]), .co(co));
endmodule
module hier(input clk, input rst, input en, output [3:0] q, output wrap);
  wire m;
  cnt2 lo(.clk(clk), .rst(rst), .ci(en), .q(q[1:0]), .co(m));
  cnt2 hi(.clk(clk), .rst(rst), .ci(m), .q(q[3:2]), .co(wrap));
endmodule
