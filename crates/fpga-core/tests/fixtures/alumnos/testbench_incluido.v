`timescale 1ns/1ps
module mod10(input clk, input rst, output reg [3:0] q);
  always @(posedge clk or posedge rst)
    if (rst) q <= 0;
    else if (q == 9) q <= 0;
    else q <= q + 1;
endmodule

module mod10_tb;
  reg clk, rst;
  wire [3:0] q;
  mod10 uut(.clk(clk), .rst(rst), .q(q));
  always #5 clk = ~clk;
  initial begin
    $dumpfile("mod10.vcd");
    $dumpvars(0, mod10_tb);
    clk = 0; rst = 1;
    #20 rst = 0;
    #200;
    @(posedge clk);
    repeat (5) @(negedge clk);
    if (q !== 4'd3) $display("ERROR: q=%d", q);
    $finish;
  end
  initial $monitor("t=%0t q=%d", $time, q);
endmodule
