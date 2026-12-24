// RAM de 32x8 con habilitación por nibble y lectura síncrona, más una ROM registrada.
module ram(input clk, input [1:0] we, input re, input [4:0] wa, input [4:0] ra, input [7:0] wd,
           output reg [7:0] rd, output reg [7:0] rom_q);
  reg [7:0] mem [0:31];
  reg [7:0] rom [0:31];
  integer i;
  initial for (i = 0; i < 32; i = i + 1) begin
    mem[i] = i * 7 + 1;
    rom[i] = (i * i) ^ 8'h5a;
  end
  always @(posedge clk) begin
    if (we[0]) mem[wa][3:0] <= wd[3:0];
    if (we[1]) mem[wa][7:4] <= wd[7:4];
    if (re) rd <= mem[ra];
    rom_q <= rom[ra];
  end
endmodule
