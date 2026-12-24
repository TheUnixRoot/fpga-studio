module RegisterFile(BusA, BusB, BusW, RA, RB, RW, RegWr, Clk, Reset_n);
    output [15:0] BusA;
    output [15:0] BusB;
    input [15:0] BusW;
    input [3:0] RA, RB, RW;
    input RegWr;
    input Clk, Reset_n;
    reg [15:0] registers [15:0];
    integer k;
    assign BusA = registers[RA];
    assign BusB = (RB == 4'd0) ? 16'd0 : registers[RB];
    always @ (posedge Clk or negedge Reset_n) begin
        if (!Reset_n) begin
            for (k = 0; k < 16; k = k + 1) begin
                registers[k] <= 0;
            end
        end else begin
            if (RegWr)
                registers[RW] <= BusW;
        end
    end
endmodule
