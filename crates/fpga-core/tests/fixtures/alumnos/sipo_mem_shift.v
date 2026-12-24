// línea de retardo con memoria desplazada (muy típico en filtros FIR)
module fir4(input clk, input rst, input signed [7:0] x, output reg signed [9:0] y);
  reg signed [7:0] taps [0:3];
  integer i;
  always @(posedge clk) begin
    if (rst) begin
      for (i = 0; i < 4; i = i + 1) taps[i] <= 0;
      y <= 0;
    end else begin
      taps[0] <= x;
      for (i = 1; i < 4; i = i + 1)
        taps[i] <= taps[i-1];
      y <= taps[0] + taps[1] + taps[2] + taps[3];
    end
  end
endmodule
