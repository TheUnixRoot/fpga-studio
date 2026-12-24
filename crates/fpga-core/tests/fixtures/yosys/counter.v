// Contador con reset asíncrono, carga y habilitación; divisor con reset síncrono y valor inicial.
module counter(input clk, input rst_n, input srst, input en, input load, input [7:0] din,
               output reg [7:0] count, output reg [3:0] div, output reg shadow, output carry);
  initial div = 4'd9;
  assign carry = &count & en;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) count <= 8'h05;
    else if (load) count <= din;
    else if (en) count <= count + 8'd1;
  always @(posedge clk)
    if (srst) div <= 4'd3;
    else if (en) div <= div - 4'd1;
  always @(negedge clk) shadow <= count[0] ^ div[3];
endmodule
