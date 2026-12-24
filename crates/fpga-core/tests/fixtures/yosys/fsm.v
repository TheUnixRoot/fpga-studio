// Detector de la secuencia 1011 con reset asíncrono y contador de detecciones con reset síncrono.
module fsm(input clk, input arst, input srst, input din, output reg found, output reg [2:0] hits, output [2:0] st);
  localparam S0 = 0, S1 = 1, S10 = 2, S101 = 3, HIT = 4;
  reg [2:0] state, next;
  assign st = state;
  always @* case (state)
    S0: next = din ? S1 : S0;
    S1: next = din ? S1 : S10;
    S10: next = din ? S101 : S0;
    S101: next = din ? HIT : S10;
    default: next = din ? S1 : S10;
  endcase
  always @(posedge clk or posedge arst)
    if (arst) state <= S0; else state <= next;
  always @(posedge clk) begin
    found <= next == HIT;
    if (srst) hits <= 0;
    else if (next == HIT) hits <= hits + 1;
  end
endmodule
