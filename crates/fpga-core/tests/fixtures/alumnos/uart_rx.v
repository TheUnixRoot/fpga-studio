module uart_rx(clk, rst, rx, data, valid);
  parameter DIV = 4;
  input clk, rst, rx;
  output [7:0] data;
  output valid;
  reg [7:0] data;
  reg valid;

  localparam IDLE=0, START=1, DATA=2, STOP=3;
  reg [1:0] state;
  reg [3:0] cnt;
  reg [2:0] bitn;
  reg rx1, rx2;   // sincronizador

  always @(posedge clk) begin
    rx1 <= rx;
    rx2 <= rx1;
  end

  always @(posedge clk or posedge rst)
    if (rst) begin
      state <= IDLE; cnt <= 0; bitn <= 0; data <= 0; valid <= 0;
    end else begin
      valid <= 0;
      case (state)
        IDLE: if (!rx2) begin state <= START; cnt <= 0; end
        START: if (cnt == DIV/2) begin cnt <= 0; state <= rx2 ? IDLE : DATA; bitn <= 0; end
               else cnt <= cnt + 1'b1;
        DATA: if (cnt == DIV-1) begin
                cnt <= 0;
                data <= {rx2, data[7:1]};
                bitn <= bitn + 1;
                if (&bitn) state <= STOP;
              end else cnt <= cnt + 1;
        STOP: if (cnt == DIV-1) begin state <= IDLE; valid <= rx2; cnt <= 0; end
              else cnt <= cnt + 1;
      endcase
    end
endmodule
