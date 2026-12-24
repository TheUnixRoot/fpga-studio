// anchos no potencia de dos, profundidad 5, escritura parcial, dirección fuera de rango, reset sin tocar todas las palabras
module raro(input clk, input rst_n, input [2:0] wa, wb, ra, input we, we2, input [4:0] d, output [4:0] q, output [4:0] r, output [2:0] f);
  reg [4:0] m [0:4]; reg fl [0:2]; reg [10:0] big [0:4];
  integer i;
  initial begin m[4] = 5'h15; m[1] = 5'h0A; fl[1] = 1; for (i=0;i<5;i=i+1) big[i] = i*100; end
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin m[0] <= 5'd7; m[2] <= 5'd0; fl[0] <= 1'b1; end
    else begin
      if (we) m[wa][3:1] <= d[2:0];
      if (we2) begin m[wb][4] <= d[4]; fl[wb[1:0]] <= d[0]; end
      if (we & we2) {m[1], fl[2]} <= {d, we};
      if (wa == 3) begin big[wb] <= {d, d, we}; big[3] <= big[2] + big[ra]; end
    end
  assign q = m[ra]; assign r = m[4] ^ big[ra][8:4]; assign f = {fl[2], fl[1], fl[0]};
endmodule
