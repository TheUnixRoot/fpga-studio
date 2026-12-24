// Banco de 4 registros con lectura asíncrona y otra lectura transparente con reset.
module regs(input clk, input rst, input we, input [1:0] wa, input [1:0] ra, input [3:0] wd,
            output [3:0] qa, output reg [3:0] qb);
  reg [3:0] file [0:3];
  integer i;
  initial for (i = 0; i < 4; i = i + 1) file[i] = 4'd12 - i;
  assign qa = file[ra];
  always @(posedge clk) begin
    if (we) file[wa] <= wd;
    if (rst) qb <= 4'd6;
    else if (we && wa == ra) qb <= wd;
    else qb <= file[ra];
  end
endmodule
