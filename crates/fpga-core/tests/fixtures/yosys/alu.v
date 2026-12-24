// ALU combinacional con operaciones con y sin signo.
module alu(input [3:0] op, input [5:0] a, input [5:0] b, output reg [5:0] y, output zero, output [2:0] cmp);
  wire signed [5:0] sa = a, sb = b;
  wire [9:0] wide = {4'd0, a};
  assign zero = y == 0;
  assign cmp = {sa < sb, a <= b, a == b};
  always @* case (op)
    4'd0: y = a + b;
    4'd1: y = a - b;
    4'd2: y = a & b;
    4'd3: y = a | b;
    4'd4: y = a ^ b;
    4'd5: y = ~(a ^ b);
    4'd6: y = a << b[2:0];
    4'd7: y = a >> b[3:0];
    4'd8: y = sa >>> b[3:0];
    4'd9: y = $signed(a[2:0]) * $signed(b[2:0]);
    4'd10: y = a[2:0] * b[2:0];
    4'd11: y = {2'd0, ^a, |b, &a, !b};
    4'd12: y = -a;
    4'd13: y = wide[b[2:0] +: 3];
    default: y = 6'd0;
  endcase
endmodule
