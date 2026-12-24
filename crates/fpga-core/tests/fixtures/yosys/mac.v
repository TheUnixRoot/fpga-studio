// Operaciones que `synth_ice40 -dsp` lleva a SB_MAC16.
module mac(
    input clk, input rst, input en,
    input signed [15:0] a, input signed [15:0] b,
    output reg signed [31:0] product, output reg signed [31:0] total,
    output [15:0] low
);
    reg signed [15:0] ra, rb;
    always @(posedge clk) begin
        ra <= a;
        rb <= b;
        product <= ra * rb;
    end
    always @(posedge clk)
        if (rst) total <= 0;
        else if (en) total <= total + a[7:0] * b[7:0];
    assign low = a[7:0] * b[15:8] - 16'd3;
endmodule
