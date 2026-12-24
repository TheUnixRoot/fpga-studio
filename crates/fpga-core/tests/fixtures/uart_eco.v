// Eco serie 8N1 con DIV ciclos por bit: devuelve cada byte con las minúsculas en mayúsculas.
module uart_eco #(parameter DIV = 8) (
  input        clk,
  input        uart_rx,
  output reg   uart_tx,
  output [7:0] led
);
  initial uart_tx = 1'b1;

  reg       r1 = 1'b1, r2 = 1'b1;   // sincronizador
  reg [7:0] rcnt = 0, rsh = 0;
  reg [3:0] rbit = 0;               // 0 = reposo, 1 = inicio, 2..9 = datos, 10 = parada
  reg       got = 0;
  always @(posedge clk) begin
    r1 <= uart_rx;
    r2 <= r1;
    got <= 0;
    if (rbit == 0) begin
      if (!r2) begin rbit <= 1; rcnt <= DIV/2 - 1; end
    end else if (rcnt != 0) rcnt <= rcnt - 1;
    else begin
      rcnt <= DIV - 1;
      rbit <= rbit + 1;
      if (rbit == 1) begin
        if (r2) rbit <= 0;
      end else if (rbit <= 9) rsh <= {r2, rsh[7:1]};
      else begin rbit <= 0; got <= r2; end
    end
  end

  wire      lower = rsh >= "a" && rsh <= "z";
  reg [7:0] hold = 0, tcnt = 0, count = 0;
  reg       full = 0;
  reg [8:0] tsh = 0;
  reg [3:0] tbit = 0;
  always @(posedge clk) begin
    if (got) begin hold <= lower ? rsh - 8'd32 : rsh; full <= 1; count <= count + 1; end
    if (tcnt != 0) tcnt <= tcnt - 1;
    else if (tbit != 0) begin
      uart_tx <= tsh[0];
      tsh <= {1'b1, tsh[8:1]};
      tbit <= tbit - 1;
      tcnt <= DIV - 1;
    end else if (full) begin
      uart_tx <= 0;
      tsh <= {1'b1, hold};
      tbit <= 9;
      tcnt <= DIV - 1;
      if (!got) full <= 0;
    end
  end
  assign led = count;
endmodule
