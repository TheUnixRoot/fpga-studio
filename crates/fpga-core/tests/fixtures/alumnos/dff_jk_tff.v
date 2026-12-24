module jk_ff(input j, input k, input clk, output reg q, output qbar);
  initial q = 0;
  assign qbar = ~q;
  always @(posedge clk)
    case ({j,k})
      2'b00: q <= q;
      2'b01: q <= 1'b0;
      2'b10: q <= 1'b1;
      2'b11: q <= ~q;
    endcase
endmodule
module ripple_counter(input clk, output [3:0] q);
  wire [3:0] qb;
  jk_ff f0(1'b1, 1'b1, clk, q[0], qb[0]);
  jk_ff f1(1'b1, 1'b1, qb[0], q[1], qb[1]);
  jk_ff f2(1'b1, 1'b1, qb[1], q[2], qb[2]);
  jk_ff f3(1'b1, 1'b1, qb[2], q[3], qb[3]);
endmodule
