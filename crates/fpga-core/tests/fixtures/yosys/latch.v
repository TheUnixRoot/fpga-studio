// Latch transparente de 4 bits, latch con reset y latch cuyo dato es lógica combinacional.
module latch(input en, input rst, input [3:0] d, output reg [3:0] q, output reg r, output reg s);
  always @* if (en) q = d;
  always @* if (rst) r = 1'b0; else if (!en) r = d[0] ^ d[1];
  always @* if (en) s = q[3] ? &d[2:0] : ^d;
endmodule
