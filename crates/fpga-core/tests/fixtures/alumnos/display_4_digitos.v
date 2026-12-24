`timescale 1ns / 1ps
// Contador de 0 a 9999 en un visualizador de 4 dígitos multiplexado.
module display(input clk, input rst_n, input sube, output reg [3:0] anodos, output reg [6:0] LED_out);
  reg [13:0] numero;
  reg [2:0] refresco;
  always @(posedge clk or negedge rst_n)
    if (!rst_n) begin
      numero <= 0;
      refresco <= 0;
    end else begin
      refresco <= refresco + 1;
      if (sube) numero <= (numero == 9999) ? 0 : numero + 37;
    end

  wire [1:0] digito = refresco[2:1];
  reg [3:0] bcd;
  always @(*)
    case (digito)
      2'b00: begin anodos = 4'b1110; bcd = numero % 10; end
      2'b01: begin anodos = 4'b1101; bcd = (numero / 10) % 10; end
      2'b10: begin anodos = 4'b1011; bcd = (numero / 100) % 10; end
      2'b11: begin anodos = 4'b0111; bcd = (numero / 1000) % 10; end
    endcase

  always @(*)
    case (bcd)
      4'd0: LED_out = 7'b1000000;
      4'd1: LED_out = 7'b1111001;
      4'd2: LED_out = 7'b0100100;
      4'd3: LED_out = 7'b0110000;
      4'd4: LED_out = 7'b0011001;
      4'd5: LED_out = 7'b0010010;
      4'd6: LED_out = 7'b0000010;
      4'd7: LED_out = 7'b1111000;
      4'd8: LED_out = 7'b0000000;
      4'd9: LED_out = 7'b0010000;
      default: LED_out = 7'bxxxxxxx;
    endcase
endmodule
