// Diseños de referencia de `tests/icarus.rs` (no están pensados para leerse como ejemplos).

module uart_tx #(parameter DIV = 3)(input clk, input rst, input start, input [7:0] data, output reg tx, output busy);
  reg [9:0] sh; reg [3:0] n; reg [$clog2(DIV)-1:0] d;
  initial begin tx = 1; sh = 0; n = 0; d = 0; end
  assign busy = n != 0;
  always @(posedge clk) 
    if (rst) begin tx <= 1'b1; n <= 0; d <= 0; end
    else if (!busy) begin if (start) begin sh <= {1'b1, data, 1'b0}; n <= 10; d <= 0; end end
    else if (d == DIV - 1) begin d <= 0; tx <= sh[0]; sh <= {1'b1, sh[9:1]}; n <= n - 1; end
    else d <= d + 1;
endmodule

module fifo #(parameter W = 8, A = 3)(input clk, rst_n, push, pop, input [W-1:0] din, output [W-1:0] dout, output full, empty, output [A:0] count);
  reg [W-1:0] mem [0:(1<<A)-1]; reg [A:0] wp = 0, rp = 0; integer i;
  initial for (i = 0; i < (1 << A); i = i + 1) mem[i] = 0;
  assign count = wp - rp, empty = wp == rp, full = count[A], dout = mem[rp[A-1:0]];
  always @(posedge clk) if (push && !full) mem[wp[A-1:0]] <= din;
  always @(posedge clk or negedge rst_n) 
    if (!rst_n) begin wp <= 0; rp <= 0; end
    else begin if (push && !full) wp <= wp + 1'b1; if (pop && !empty) rp <= rp + 1'b1; end
endmodule

module fifo_reg(input clk, push, pop, input [11:0] din, output reg [11:0] q, output reg v);
  reg [11:0] mem [15:0]; reg [3:0] wp, rp; reg [4:0] n; integer i;
  initial begin q = 0; v = 0; wp = 0; rp = 0; n = 0; for (i = 0; i < 16; i = i + 1) mem[i] = 12'hA5A ^ i; end
  wire we = push & ~n[4], re = pop & |n;
  always @(posedge clk) begin
    q <= mem[rp]; v <= re;
    if (we) begin mem[wp] <= din; wp <= wp + 4'd1; end
    if (re) rp <= rp + 4'd1;
    case ({we, re}) 2'b10: n <= n + 1; 2'b01: n <= n - 1; default: ; endcase
  end
endmodule

module semaforo(input clk, rst, car, ped, output reg [1:0] r, y, g, output [3:0] t);
  localparam [2:0] AG = 0, AY = 1, RR1 = 2, BG = 3, BY = 4, RR2 = 5;
  reg [2:0] s = AG, nx; reg [3:0] cnt = 0; assign t = cnt; reg last;
  always @* begin
    nx = s; last = 0;
    case (s) AG: last = cnt >= 7 && (car || ped); AY, BY: last = cnt == 2; RR1, RR2: last = cnt == 0; BG: last = cnt == 9 || !car && cnt > 3; default: last = 1; endcase
    if (last) case (s) AG: nx = AY; AY: nx = RR1; RR1: nx = BG; BG: nx = BY; BY: nx = RR2; default: nx = AG; endcase
  end
  always @(posedge clk or posedge rst) if (rst) begin s <= RR2; cnt <= 0; end else begin s <= nx; cnt <= last ? 4'd0 : &cnt ? cnt : cnt + 4'd1; end
  always @* begin r = 2'b11; y = 0; g = 0; casez (s) 3'b000: {r[0], g[0]} = 2'b01; 3'b001: {r[0], y[0]} = 2'b01; 3'b011: {r[1], g[1]} = 1; 3'b100: {r[1], y[1]} = 1; endcase end
endmodule

module barrel(input [15:0] a, input [3:0] s, input [2:0] op, output reg [15:0] y);
  wire [31:0] d = {a, a};
  always @* case (op) 0: y = a << s; 1: y = a >> s; 2: y = $signed(a) >>> s; 3: y = d >> s; 4: y = (d << s) >> 16; 5: y = d[s +: 16]; 6: y = {16{a[s]}}; default: y = ~(a >>> s); endcase
endmodule

module prio(input [11:0] req, output reg [3:0] idx, output any, output [11:0] oh, output reg [3:0] lz);
  integer i; assign any = |req; assign oh = req & (~req + 1'b1);
  always @* begin idx = 0; for (i = 11; i >= 0; i = i - 1) if (req[i]) idx = i; end
  always @* casez (req) 12'b1???????????: lz = 0; 12'b01??????????: lz = 1; 12'b001?????????: lz = 2; 12'b0001????????: lz = 3; 12'b00001???????: lz = 4;
    12'b000001??????: lz = 5; 12'b0000001?????: lz = 6; 12'b0000_0001_????: lz = 7; 12'b0000_0000_1???: lz = 8; 12'b0000_0000_01??: lz = 9; 12'b0000_0000_001?: lz = 10; 12'b1: lz = 11; default: lz = 12; endcase
endmodule

module crc16(input clk, rst, en, input [7:0] d, output reg [15:0] crc, output reg [15:0] l);
  function [15:0] next; input [15:0] c; input [7:0] b; integer k; begin next = c ^ {b, 8'h00}; for (k = 0; k < 8; k = k + 1) next = next[15] ? (next << 1) ^ 16'h1021 : next << 1; end endfunction
  initial begin crc = 16'hFFFF; l = 16'hACE1; end
  always @(posedge clk) begin if (rst) crc <= 16'hFFFF; else if (en) crc <= next(crc, d); l <= {l[14:0], l[15] ^ l[13] ^ l[12] ^ l[10]}; end
endmodule

module spi(input clk, rst_n, go, miso, input [7:0] din, output reg sck, output mosi, output ss, output reg [7:0] dout, output reg done);
  reg [7:0] sh; reg [2:0] n; reg act; assign mosi = sh[7], ss = !act;
  initial begin sck = 0; dout = 0; done = 0; sh = 0; n = 0; act = 0; end
  always @(posedge clk or negedge rst_n) 
    if (!rst_n) begin sck <= 0; act <= 0; done <= 0; n <= 0; sh <= 8'h00; end
    else begin done <= 1'b0;
      if (!act) begin if (go) begin act <= 1; sh <= din; n <= 7; end end
      else begin sck <= ~sck; if (sck) begin sh <= {sh[6:0], miso}; if (n == 0) begin act <= 0; done <= 1; dout <= {sh[6:0], miso}; end n <= n - 1; end end
    end
endmodule

module dabble(input [11:0] bin, output reg [15:0] bcd, output [6:0] seg);
  integer i, j;
  always @* begin bcd = 0; for (i = 11; i >= 0; i = i - 1) begin for (j = 0; j < 4; j = j + 1) if (bcd[j*4 +: 4] > 4) bcd[j*4 +: 4] = bcd[j*4 +: 4] + 3; bcd = {bcd[14:0], bin[i]}; end end
  function [6:0] s7(input [3:0] v); case (v) 0: s7 = 7'h3f; 1: s7 = 7'h06; 2: s7 = 7'h5b; 3: s7 = 7'h4f; 4: s7 = 7'h66; 5: s7 = 7'h6d; 6: s7 = 7'h7d; 7: s7 = 7'h07; 8: s7 = 7'h7f; 9: s7 = 7'h6f; default: s7 = 7'h40; endcase endfunction
  assign seg = s7(bcd[3:0]);
endmodule

module alu12(input signed [11:0] a, b, input [3:0] op, output reg signed [11:0] y, output z, output reg v, c);
  wire [12:0] s = a + b, u = {1'b0, a} - {1'b0, b}; assign z = ~|y;
  always @* begin v = 0; c = 0; y = 12'sd0;
    case (op) 4'd0: begin {c, y} = {1'b0, a} + {1'b0, b}; v = a[11] == b[11] && y[11] != a[11]; end
      4'd1: begin y = a - b; c = u[12]; v = (a[11] ^ b[11]) & (y[11] ^ a[11]); end
      4'd2: y = a & b; 4'd3: y = a | b; 4'd4: y = a ^ b; 4'd5: y = a < b; 4'd6: y = $unsigned(a) < $unsigned(b); 4'd7: y = a >>> b[3:0]; 4'd8: y = a <<< b[3:0]; 4'd9: y = -a;
      4'd10: y = a > b ? a : b; 4'd11: y = a[11] ? -a : a; 4'd12: y = {a[5:0], b[11:6]}; 4'd13: y = (a + b) >>> 1; 4'd14: y = s[12:1]; default: y = ~a; endcase end
endmodule

module divider(input clk, rst, go, input [7:0] n, dv, output reg [7:0] q, r, output busy);
  reg [3:0] i; reg [7:0] b; assign busy = |i; wire [8:0] t = {r, q[7]} - {1'b0, b};
  initial begin q = 0; r = 0; i = 0; b = 0; end
  always @(posedge clk or posedge rst) if (rst) {i, q, r, b} <= 28'd0; else if (i == 0) begin if (go) begin i <= 4'd8; q <= n; r <= 0; b <= dv; end end
    else begin i <= i - 1; if (t[8]) begin r <= {r[6:0], q[7]}; q <= {q[6:0], 1'b0}; end else begin r <= t[7:0]; q <= {q[6:0], 1'b1}; end end
endmodule

module multipliers(input clk, go, input signed [7:0] a, b, output reg [15:0] p, output rdy, output signed [15:0] c);
  reg [7:0] m; reg [3:0] k; assign rdy = k == 0; assign c = a * b; initial begin p = 0; m = 0; k = 0; end
  always @(posedge clk) if (rdy) begin if (go) begin p <= {8'd0, b}; m <= a; k <= 8; end end
    else begin p <= {p[0] ? p[15:8] + m : {1'b0, p[15:8]}, p[7:1]}; k <= k - 4'd1; end
endmodule

module regfile(input clk, we, input [2:0] ra, rb, rc, w, input [8:0] d, output [8:0] a, b, c, output reg [8:0] q);
  reg [8:0] x [1:7]; integer i; initial begin for (i = 1; i < 8; i = i + 1) x[i] = i * 9'd73; q = 0; end
  assign a = ra == 0 ? 0 : x[ra], b = rb ? x[rb] : 9'd0, c = rc == 0 ? 9'd0 : (we && w == rc) ? d : x[rc];
  always @(posedge clk) begin if (we && w != 0) x[w] <= d; q <= x[ra | 3'd1]; end
endmodule

module beram(input clk, input [3:0] be, input [4:0] ad, ad2, input [31:0] d, output reg [31:0] q, output [31:0] qa, output reg [31:0] q3, output reg [31:0] q4);
  reg [31:0] m [0:31]; integer i, k; initial begin q = 0; q3 = 0; q4 = 0; for (i = 0; i < 32; i = i + 1) m[i] = i * 32'h01030507; end
  assign qa = m[ad];
  always @(posedge clk) begin for (k = 0; k < 4; k = k + 1) if (be[k]) m[ad][8*k +: 8] <= d[8*k +: 8]; q <= m[ad2]; if (be[0]) q3 <= m[ad2]; end
  always @(negedge clk) q4 <= m[ad2];
endmodule

module roms(input clk, input [3:0] a, output reg [7:0] y, output [7:0] z, output reg [4:0] w);
  reg [7:0] r [0:15]; integer i; initial begin y = 0; w = 0; for (i = 0; i < 16; i = i + 1) r[i] = (i * i) ^ 8'h5A; r[3] = 8'hFF; end
  always @(posedge clk) y <= r[a]; assign z = r[~a] ^ r[5];
  always @(posedge clk) case (a) 4'h0: w <= 5'd3; 4'h1: w <= 5'd30; 4'h2: w <= 5'd17; 4'h7: w <= 5'd9; 4'hF: w <= 5'd21; default: w <= {1'b1, a}; endcase
endmodule

module gray #(parameter N = 5)(input clk, rst_n, en, output [N-1:0] b, g, bk, output [3:0] t);
  reg [N-1:0] c = 0; genvar i; assign b = c, g = c ^ (c >> 1); assign bk[N-1] = g[N-1];
  generate for (i = N - 2; i >= 0; i = i - 1) begin : k assign bk[i] = bk[i+1] ^ g[i]; end endgenerate
  always @(posedge clk or negedge rst_n) if (~rst_n) c <= 0; else if (en) c <= c + 1;
  generate for (i = 0; i < 4; i = i + 1) begin : tog reg q = 0; if (i == 0) begin always @(posedge clk) q <= ~q; end else begin always @(posedge clk) if (&t[i-1:0]) q <= !q; end assign t[i] = q; end endgenerate
endmodule

module hamming(input [3:0] d, input [6:0] e, output [6:0] c, output [3:0] o, output [2:0] s);
  function [6:0] enc; input [3:0] x; enc = {x[3], x[2], x[1], x[1] ^ x[2] ^ x[3], x[0], x[0] ^ x[2] ^ x[3], x[0] ^ x[1] ^ x[3]}; endfunction
  assign c = enc(d); wire [6:0] r = c ^ e; assign s = {^(r & 7'b1111000), ^(r & 7'b1100110), ^(r & 7'b1010101)};
  wire [6:0] f = r ^ (s == 0 ? 7'd0 : 7'd1 << (s - 1)); assign o = {f[6:4], f[2]};
endmodule

module clocks(input clk, input rst, input [3:0] d, output reg [3:0] q, output reg [3:0] n, output reg [2:0] slow, output reg [2:0] g);
  reg [2:0] div; reg en; wire dclk = div[1]; wire gclk = clk & en; initial begin q = 0; n = 9; slow = 5; g = 0; div = 0; en = 0; end
  always @(posedge clk or posedge rst) if (rst) div <= 0; else div <= div + 3'd1;
  always @(negedge clk) begin en <= d[0]; n <= d ^ q; end
  always @(posedge dclk) q <= d + q; always @(negedge div[2] or posedge rst) if (rst) slow <= 3'd6; else slow <= slow - 1;
  always @(posedge gclk) g <= g + 1'd1;
endmodule

module latches(input g, input [1:0] sel, input [7:0] d, output reg [7:0] q, output reg [3:0] p, output reg [2:0] r);
  initial begin q = 8'h3C; p = 4'b0101; r = 0; end
  always @* if (g) q = d;
  always @* case (sel) 2'd0: p[1:0] = d[1:0]; 2'd1: p[3:2] = d[3:2]; 2'd2: p = ~d[7:4]; endcase
  always @* if (!g) r <= d[4:2];
endmodule

module dynsel(input clk, input [2:0] sel, wsel, input w, input [63:0] bus, output [7:0] y, output [3:0] z, output reg [15:0] s, output reg [0:7] k);
  assign y = bus[sel*8 +: 8], z = bus[{sel, 3'b111} -: 4]; initial begin s = 16'h8001; k = 8'h0F; end
  always @(posedge clk) begin if (w) s[wsel*2 +: 2] <= bus[1:0]; else s[wsel] <= ^bus; k[wsel] <= bus[wsel]; end
endmodule

module minicpu(input clk, rst, input [3:0] in, output [7:0] out, output [4:0] pc, output z);
  reg [8:0] rom [0:31]; reg [7:0] ram [0:15]; reg [4:0] p = 0; reg [7:0] a = 0, o = 0; reg zf = 0; integer i;
  initial begin for (i = 0; i < 16; i = i + 1) ram[i] = 8'd0; for (i = 0; i < 32; i = i + 1) rom[i] = 9'h1E0 | i;
    rom[0] = 9'h003; rom[1] = 9'h025; rom[2] = 9'h0A0; rom[3] = 9'h045; rom[4] = 9'h025; rom[5] = 9'h061; rom[6] = 9'h0C1; rom[7] = 9'h105; rom[8] = 9'h0E2; rom[9] = 9'h141; rom[10] = 9'h1E1; end
  wire [8:0] ir = rom[p]; wire [3:0] op = ir[8:5]; wire [7:0] m = ram[ir[3:0]], imm = {3'd0, ir[4:0]};
  assign out = o, pc = p, z = zf;
  always @(posedge clk) if (rst) begin p <= 0; a <= 0; zf <= 0; end else begin
    p <= p + 5'd1;
    case (op) 4'd0: a <= imm; 4'd1: ram[ir[3:0]] <= a; 4'd2: a <= a + m; 4'd3: {zf, a} <= a - imm; 4'd4: a <= m; 4'd5: a <= {4'd0, in}; 4'd6: a <= a + imm + in; 4'd7: a <= a ^ m; 4'd8: if (!zf) p <= ir[4:0];
      4'd10: o <= a; 4'd15: begin p <= ir[4:0]; zf <= a == 0; end default: ; endcase end
endmodule

module cas #(parameter W = 4)(input [W-1:0] a, b, output [W-1:0] lo, hi); wire s = a > b; assign lo = s ? b : a, hi = s ? a : b; endmodule
module sort4(input [31:0] x, output [31:0] y, output [7:0] med); wire [7:0] p0, p1, p2, p3, q1, q2, r0, r1, r2, r3;
  cas #(8) u0(x[7:0], x[15:8], p0, p1); cas #(.W(8)) u1(.a(x[23:16]), .b(x[31:24]), .lo(p2), .hi(p3)); cas #(8) u2(p0, p2, r0, q2), u3(p1, p3, q1, r3); cas #(8) u4(.a(q1), .b(q2), .hi(r2), .lo(r1));
  assign y = {r3, r2, r1, r0}, med = (r1 + r2) / 2;
endmodule

module sat(input clk, rst, input signed [7:0] a, b, output reg signed [7:0] y, output signed [9:0] z, output reg signed [11:0] acc);
  wire signed [8:0] s = a + b; initial acc = -12'sd5;
  always @* if (s > 127) y = 127; else if (s < -128) y = -128; else y = s;
  assign z = a * 2 - (b >>> 1) + (a[0] ? -1 : 1);
  always @(posedge clk) if (rst) acc <= -1; else acc <= acc - (acc >>> 3) + a;
endmodule

module fa(input a, b, c, output s, co); assign {co, s} = a + b + c; endmodule
module popc #(parameter N = 16)(input [N-1:0] x, output [$clog2(N):0] n, output par, maj, output [N-1:0] rev);
  generate if (N == 1) begin : one assign n = x; end else begin : two wire [$clog2(N)-1:0] l, h; popc #(N/2) a(.x(x[N/2-1:0]), .n(l)); popc #(.N(N/2)) b(.x(x[N-1:N/2]), .n(h)); assign n = l + h; end endgenerate
  assign par = ^x, maj = n > N / 2; genvar i; generate for (i = 0; i < N; i = i + 1) begin : r assign rev[i] = x[N-1-i]; end endgenerate
endmodule
module popc16(input [15:0] x, output [4:0] n, output par, maj, output [15:0] rev); popc u(x, n, par, maj, rev); endmodule

module fir(input clk, input signed [7:0] x, output reg signed [15:0] y, output [7:0] h);
  reg signed [7:0] z [0:3]; reg signed [7:0] z0 = 0, z1 = 0, z2 = 0, z3 = 0; initial y = 0; assign h = z3;
  always @(posedge clk) begin {z3, z2, z1, z0} <= {z2, z1, z0, x}; y <= z0 * 3 - z1 * 8'sd5 + z2 * 7 - (z3 <<< 2); end
endmodule

module widemem(input clk, we, input [8:0] a, b, c, input [47:0] d, output [47:0] x, y, z, output reg [47:0] s);
  reg [47:0] m [0:511]; integer i; initial begin s = 0; for (i = 0; i < 512; i = i + 1) m[i] = {i[15:0], 16'hBEEF ^ i[15:0], ~i[15:0]}; end
  assign x = m[a & 9'h103], y = m[b & 9'h103], z = m[c & 9'h103];
  always @(posedge clk) begin s <= m[b & 9'h103]; if (we) m[a & 9'h103] <= d; end
endmodule

module afifo(input wc, rc, we, re, input [5:0] d, output [5:0] q, output full, empty);
  reg [5:0] m [0:7]; reg [3:0] wb, wg, rb, rg, w1, w2, r1, r2; integer i; initial begin {wb, wg, rb, rg, w1, w2, r1, r2} = 0; for (i = 0; i < 8; i = i + 1) m[i] = 0; end
  wire [3:0] wn = wb + (we & ~full), rn = rb + (re & ~empty); assign full = wg == {~r2[3:2], r2[1:0]}, empty = rg == w2, q = m[rb[2:0]];
  always @(posedge wc) begin wb <= wn; wg <= wn ^ (wn >> 1); {r2, r1} <= {r1, rg}; if (we & ~full) m[wb[2:0]] <= d; end
  always @(posedge rc) begin rb <= rn; rg <= rn ^ (rn >> 1); {w2, w1} <= {w1, wg}; end
endmodule

module onehot(input clk, rst_n, n, di, output [3:0] st, output reg out, output reg [2:0] chg);
  reg [3:0] s; assign st = s; initial begin s = 4'b0001; out = 0; chg = 0; end
  always @(posedge clk or negedge rst_n) if (!rst_n) begin s <= 4'b0001; out <= 1'b0; chg <= 3'd0; end else begin out <= 0; chg <= 0;
    case (1'b1) s[0]: s <= di ? 4'b0100 : n ? 4'b0010 : s; s[1]: s <= di ? 4'b1000 : n ? 4'b0100 : s; s[2]: if (di) begin s <= 4'b0001; out <= 1; end else if (n) s <= 4'b1000;
      s[3]: if (n | di) begin s <= 4'b0001; out <= 1; chg <= di ? 3'd5 : 3'd0; end endcase end
endmodule

module pwm(input clk, input [7:0] cmp, input load, output pwm, output tc, output [2:0] ps, output reg db);
  parameter TOP = 8'd19; reg [7:0] c, shadow; reg [2:0] p, h; initial begin c = 0; shadow = 8; p = 0; h = 0; db = 0; end
  assign tc = c == TOP, pwm = c < shadow, ps = p;
  always @(posedge clk) begin p <= p == 3'd4 ? 3'd0 : p + 3'd1; if (p == 0) c <= tc ? 8'd0 : c + 8'd1; if (tc & load) shadow <= cmp; h <= {h[1:0], load}; if (&h) db <= 1; else if (~|h) db <= 0; end
endmodule

module cordic(input signed [9:0] x, y, input signed [5:0] z, output signed [9:0] a, b, output l, output [2:0] e);
  wire d = z >= 0; assign a = d ? x - (y >>> 2) : x + (y >>> 2); assign b = d ? y + (x >>> 2) : y - (x >>> 2);
  assign l = x < y && !(z == -6'sd1) || x === y; assign e = {x <= y, $unsigned(x) >= $unsigned(y), $signed({1'b0, x}) > y};
endmodule

module shifters(input clk, rst, sd, ws, output reg [7:0] l, r, output v, output reg [0:11] sh);
  reg [7:0] s; reg w1, w2; assign v = w1 ^ w2; initial begin l = 0; r = 0; s = 0; w1 = 0; w2 = 0; sh = 12'h001; end
  always @(posedge clk or posedge rst) if (rst) begin s <= 0; w1 <= 0; w2 <= 0; sh <= 12'hF0F; end else begin s <= {s, sd}; w1 <= ws; w2 <= w1; if (v) if (w2) l <= s; else r <= s; sh <= {sh[1:11], sh[0] ^ sd}; sh[5:6] <= {sh[6], sh[5]}; end
endmodule

module mux7(input clk, hs, input [3:0] a, b, c, d, output reg [3:0] an, output reg [3:0] dg, output [1:0] t);
  reg [1:0] s = 0; assign t = s; always @(posedge clk) if (hs) s <= s + 1;
  always @(s or a or b or c or d) begin an = 4'b1111; an[s] = 1'b0; case (s) 2'b00: dg = a; 2'b01: dg = b; 2'b10: dg = c; 2'b11: dg = d; endcase end
endmodule

module blocking(input clk, input [1:0] mode, input [15:0] d, output reg [19:0] sum, output reg [15:0] mx, mn, output reg [8:0] bl);
  reg [15:0] t; reg [3:0] nib; integer i; initial begin sum = 0; mx = 0; mn = 16'hFFFF; bl = 0; t = 0; nib = 0; end
  always @(posedge clk) begin t = d; bl = 0; for (i = 0; i < 4; i = i + 1) begin nib = t[3:0]; bl = bl + nib * (i + 1); t = t >> 4; end
    sum <= mode[0] ? 20'd0 : sum + bl; if (mode == 2'd2) begin mx <= 0; mn <= -1; end else begin if (d > mx) mx <= d; if (d < mn) mn <= d; end end
endmodule

module vga(input clk, h, v, output [3:0] x, y, output hit, output reg [2:0] rgb);
  reg [3:0] cx = 0, cy = 0; assign x = cx, y = cy; wire last = cx == 12; assign hit = (cx - 4'd5) < 4'd3 && cy[2:1] == 2'b01;
  always @(posedge clk) begin if (h | last) cx <= 0; else cx <= cx + 1; if (v) cy <= 0; else if (last) cy <= cy == 9 ? 0 : cy + 1; end
  always @* if (cx > 10 || cy > 8) rgb = 0; else if (hit) rgb = 3'b110; else rgb = {cx[0] ^ cy[0], cx[1], cy[1]};
endmodule

module ramens(input clk, en, we, input [2:0] a, input [4:0] d, output reg [4:0] q, qe, output [4:0] qo);
  reg [4:0] m [0:7]; reg [2:0] ar; integer i; initial begin q = 5'd21; qe = 0; ar = 0; for (i = 0; i < 8; i = i + 1) m[i] = 31 - i; end assign qo = m[ar];
  always @(posedge clk) begin q <= m[a]; ar <= a; if (en) begin if (we) m[a] <= d; else qe <= m[a]; end end
endmodule

module dupregs(input clk, r1, input [2:0] d, output [2:0] a, b, c, e, f);
  reg [2:0] x = 5, y = 5, z = 5, w = 2, k = 3; assign a = x, b = y, c = z, e = w, f = k;
  always @(posedge clk or posedge r1) if (r1) x <= 5; else x <= d; always @(posedge clk or posedge r1) if (r1) y <= 2; else y <= d;
  always @(posedge clk) z <= d; always @(posedge clk or posedge r1) if (r1) w <= 5; else w <= w; always @(negedge clk or posedge r1) if (r1) k <= 3; else k <= 3;
endmodule

module ext(input [5:0] a, input signed [5:0] b, input [5:0] c, output [5:0] y, z, w); assign y = a, z = b, w = c; endmodule
module puertos(input [2:0] x, input signed [2:0] s, input [7:0] a, output [5:0] y, z, w, output [7:0] u, output [3:0] v);
  // Una expresión conectada a un puerto se evalúa con su propio ancho y después se extiende.
  ext e(.a(-x), .b(s), .c(x + 3'd5), .y(y), .z(z), .w(w));
  // Función constante con un índice calculado que se sale del vector: se descarta, no es un error.
  function [7:0] f; input [3:0] k; reg [2:0] t; begin t = k[2:0]; t[k[1:0] +: 2] = 2'b11; t[t[1:0]] = 1'b0; f = {k, 1'b0, t}; end endfunction
  assign u = f(4'd7) ^ f(a[3:0]), v = f(4'd2) >> a[1:0];
endmodule

module casos(input signed a, input signed [3:0] b, input [4:0] c, output reg [3:0] y, z, output reg [1:0] w, output reg [2:0] k);
  always @* begin
    z = 0; case (b) 4'd6: z = 1; -3: z = 2; 5'd13: z = 3; endcase
    w = 0; case (b) -3: w = 1; 6: w = 2; -8, 7: w = 3; endcase
    casex (c) 5'b1xx01: y = {3'b101, a}; 5'bx1?10: y = 4'd9; 5'b00_z0z: y = c[3:0]; default: y = {4{a}}; endcase
    k = 0; case (1'b1) c[4]: k = 1; c[2] & c[0]: k = 2; b < 0: k = 3; a: k = 4; endcase
  end
endmodule

module parcial(input clk, input [2:0] i, d, input en, output reg [3:0] q, output reg [5:2] r, output reg [0:7] s);
  initial begin q = 4'b0110; r = 1; s = 8'h81; end
  always @(posedge clk) begin
    q[i +: 3] <= d; if (en) q[0] <= ^q;
    r[i] <= d[0]; if (!en) r[i -: 2] <= d[2:1]; s[i +: 3] <= d;
    {s[7], r[5]} <= d + {1'b0, i[1:0]};
  end
endmodule

module azar0(input wire  clk, input wire  srst, input wire [6:0] in1, input wire signed [4:0] in2, input wire [4:0] in3, input wire [1:0] in4, output wire  o0, output wire signed [5:0] o1, output wire signed [1:0] o2, output wire [2:0] o3, output wire  p0, output wire [6:0] p1, output wire [3:0] p2);
reg signed [1:0] r11; initial r11 = -15;
reg signed [3:0] m12 [0:4]; integer i13;
initial for (i13 = 0; i13 < 5; i13 = i13 + 1) m12[i13] = i13 * 5 + 7;
integer i17;
reg [3:0] q18; initial q18 = 0;
function  f5;
  input [3:0] a6;
  input signed [3:0] a7;
  input [5:0] a8;
  reg [2:0] t9;
  integer i10;
  begin
    t9 = ((a7 ? a8 : a6) >>> a6[2:0]);
    case ({a6, a6, a6})
      t9: begin
        t9[2:1] = a7;
        casex ({a8[3], a8[4], a8[4]})
          3'b1?0: begin
            t9[a8[1] +: 1] = a7[0];
            t9[2:0] = {4'd3, a7, (a7 + a8)};
          end
          3'bxx0: begin
            t9 = ((t9 - t9) & (a8 ? 1'o0 : a6));
            t9 = {t9[2:1]};
          end
          default: begin
            t9 = a6;
          end
        endcase
        t9 = ((t9 ? a6 : a6[2]) || {1{a7}});
      end
    endcase
    f5 = a6[2:0];
  end
endfunction
wire  w14;
assign w14 = in2;
wire signed [6:0] w15;
genvar g16;
generate for (g16 = 0; g16 < 7; g16 = g16 + 1) begin : bg16
  if (g16 % 2 == 0) begin assign w15[g16] = in1[g16] ^ ((+ in4)); end else begin assign w15[g16] = in3[2]; end
end endgenerate
always @(posedge clk) q18 <= m12[{r11[1:0]}];
always @(posedge clk) begin
  r11 <= (3 * in1);
  r11[in1[1:0]] <= f5((w14 >>> 5), {w15, w15}, (~& 31));
  if (in2[3]) m12[{in1[5], in4[0]}] <= f5(2'b11, in1, in1[3]);
  if (srst) begin
    r11 <= 2'o0;
  end
end
assign o0 = (((0 & in4) - {r11, r11}) ? w15 : (& (in1 >= in2)));
assign o1 = ($unsigned((r11 | w15)) - ((5'shf - w14) + (r11 ? r11 : q18[1])));
assign o2 = w14;
assign o3 = in3;
assign p0 = w14;
assign p1 = w15;
assign p2 = q18;
endmodule

module azar1(input wire  clk, input wire  srst, input wire  in1, input wire [4:0] in2, input wire [2:0] in3, output wire [5:0] o0, output wire [2:0] o1, output wire [6:0] o2, output wire [5:0] o3, output wire  p0, output wire [6:0] p1, output wire [31:0] p2);
localparam signed [0:0] P4 = 1'sd0;
reg [2:0] r11 = 3'sd7;
reg [3:0] r12; initial r12 = 255;
integer i19;
integer i20;
function [3:0] f5;
  input [2:0] a6;
  input [3:0] a7;
  input [1:0] a8;
  reg signed [3:0] t9;
  integer i10;
  begin
    t9 = {3{a8[1:0]}};
    t9[t9[1] +: 1] = (a7 * t9);
    f5 = (! t9[3]);
  end
endfunction
wire [1:0] w13;
assign w13 = $signed(r12[3:1]);
wire signed [4:0] w14;
genvar g15;
generate for (g15 = 0; g15 < 5; g15 = g15 + 1) begin : bg15
  if (g15 % 2 == 0) begin assign w14[g15] = in2[g15] | ((r12 - in3)); end else begin assign w14[g15] = in2[1]; end
end endgenerate
reg signed  c16;
reg [6:0] c17;
integer i18;
always @* begin
  c16 = (| f5(w14, in1, w13));
  c17 = $unsigned((r12[3:2] + r11));
  c16 = (in1 >> r11[0]);
end
always @(posedge clk) begin
  r11 <= ((in1 > r12) | (in3 - 6'h31));
  for (i19 = 2; i19 >= 0; i19 = i19 - 1) r11[i19] <= c17[i19] | (in2[4:0] ? in1 : c16);
end
always @(negedge clk) begin
  if (({1{r12[2:0]}} ? (c16 ? 4'b1000 : r11) : {in3[2], r11, w13})) begin
    r12 <= (in2[4:1] ? {1{in1}} : in3);
    r12 <= ((3'b100 !== r12) | (100 ^ r11));
  end
  else begin
    r12 <= P4;
    r12 <= {1{in2}};
    r12 <= in2;
  end
  if ({1{w14[1]}}) begin
    r12 <= (((r11 ? 2'd3 : 5'o20) ? f5(r12[2:1], in1, w13[0]) : (~& c16)) & {2{r11}});
  end
  else begin
    r12 <= (8 >>> 6);
    r12 <= (w14[0] * 7'h0);
    r12 <= (r12 & w13[0]);
  end
end
integer k21;
always @* begin
  k21 = ($signed(w13) > {c17, c17[1], in1});
  if ({c16}) k21 = k21 ^ (! in3);
end
assign o0 = (5'so37 <<< 6);
assign o1 = (((~| c17[1]) === (k21 >>> r12[2:1])) <<< 8);
assign o2 = w13;
assign o3 = ({r12, in2[3:0]} || (c16 <= (in3[1:0] % 5'd4)));
assign p0 = c16;
assign p1 = c17;
assign p2 = k21;
endmodule

module azar2(input wire  clk, input wire  rst_n, input wire [7:1] in1, input wire [1:0] in2, input wire [3:0] in3, input wire signed [4:0] in4, input wire [3:0] in5, output wire [14:0] o0, output wire signed [4:0] o1, output wire signed [6:0] o2, output wire  p0, output wire  p1, output wire [6:0] p2);
reg  r6; initial r6 = -37;
reg [3:0] r7 = 4'sb1000;
reg [7:4] r8 = 4'h3;
reg signed [1:0] r9 = 7;
reg [0:5] r10 = 6'h20;
reg  r11 = 1'so0;
reg [6:0] m12 [0:7]; integer i13;
initial for (i13 = 0; i13 < 8; i13 = i13 + 1) m12[i13] = i13 * 69 + 1;
reg  t16; initial t16 = 0;
integer i17;
reg [6:0] q18; initial q18 = 0;
integer i19;
reg  c14;
integer i15;
always @* begin
  c14 = (r6 * in4[0]);
  c14 = m12[in1[6:4]];
end
always @(posedge clk or negedge rst_n) 
  if (~rst_n) begin
    r6 <= 1'so0;
    r7 <= 4'sb0;
    r8 <= 4'd7;
  end else begin
  t16 = ({r6} ? in1 : {in1, in3[2:1], in3[1]});
  r6 <= r8;
  r6 <= (in4 ? -12 : r7[1]);
  r7 <= $unsigned(5'h10);
  if (in5[1]) m12[{in5[2], r9[1], r9[0]}] <= {r9[1:0], in3[2:0], in4}; else if (in1[5]) m12[in5[2:0]] <= (in3 - in4);
  if (in4[2]) q18 <= m12[in3[2:0]];
  end
always @(posedge clk or negedge rst_n) 
  if (~rst_n) begin
    r9 <= -26;
    r10 <= 6'h20;
    r11 <= 5;
  end else begin
  for (i19 = 0; i19 < 2; i19 = i19 + 1) if (in4[i19]) r9[i19] <= m12[in1[6:4]];
  end
assign o0 = 6'o0;
assign o1 = in1;
assign o2 = (r11 + r7);
assign p0 = r11;
assign p1 = c14;
assign p2 = q18;
endmodule

module azar3(input wire  in1, input wire signed [0:4] in2, input wire signed  in3, output wire signed  o0, output wire [6:0] p0, output wire [4:0] p1, output wire [2:0] p2);
localparam P4 = 2'sd0;
localparam P5 = 3'd0;
localparam P6 = 6'h28;
reg [0:6] c7;
reg [4:0] c8;
integer i9;
always @* begin
  c7 = $unsigned(in1);
  c8 = ((^ c7[3]) - {in1});
  c7[3] = (3 - in2[4]);
  if (((^ in2) - {4{c7}})) begin
    c7 = ((4'so10 !== c8) != in3);
  end
  else begin
    casez (c7[2:5])
      4'b?z0?: begin
        c8[4:0] = ({3'd2, c7} <= ($unsigned(in2) && (in2[2] & 100)));
        {c7, c8[1:0]} = in2;
        {c8, c7[1:6]} = $unsigned(in1);
      end
      4'bzz01: begin
        c8 = ((2 ^ c8) ? $signed(in1) : (in1 - c8));
        c8 = (in1 | in1);
      end
    endcase
    for (i9 = 6; i9 >= 0; i9 = i9 - 1) c7[i9] = c7[1] | (c7[5] >>> in2[1:4]);
    if (in2[0:1]) begin
      c8[4:2] = ((in2 === in1) ? (P5 ? 3'o2 : in1) : in2);
    end
  end
end
wire signed [2:0] w10;
assign w10 = in1;
assign o0 = {c8[3:2]};
assign p0 = c7;
assign p1 = c8;
assign p2 = w10;
endmodule

module azar4(input wire [1:0] in1, input wire  in2, output wire  o0, output wire signed [6:0] o1, output wire signed [5:0] o2, output wire [1:0] p0, output wire [4:0] p1, output wire [6:0] p2);
function [3:0] f3;
  input [1:0] a4;
  input [2:0] a5;
  input [4:0] a6;
  reg [2:0] t7;
  integer i8;
  begin
    t7 = ((a5 | a5) ? (a5[1] - a5) : (-4 >= a5));
    for (i8 = 0; i8 < 3; i8 = i8 + 2) t7[i8] = a5[i8] ^ (3'b110 - t7[t7[2]]);
    f3 = {a6[4:1]};
  end
endfunction
wire [6:1] w9;
assign w9 = in2;
wire [1:0] w10;
genvar g11;
generate for (g11 = 0; g11 < 2; g11 = g11 + 1) begin : bg11
  assign w10[g11] = in1[g11] & ((in2 || in2));
end endgenerate
wire [4:0] w12 = (^ ((in2 - w10) ? (w9[5:2] != w10[in1[0]]) : (& w9[w9[4:3] + 1])));
reg [6:0] c13;
integer i14;
always @* begin
  c13 = ({in2, w10[1:0]} - (w9 != w12));
  if ((w12[2:1] - (w9 ^~ 7))) begin
    for (i14 = 0; i14 < 7; i14 = i14 + 2) c13[i14] = w12[4] & (w9 > 5'sd31);
  end
  else begin
    if (((w9 > -10) & (w9[3] !== w9[{in1[1:0]} + 1]))) begin
      c13 = $signed(in1);
      c13[6:0] = (((in1 + in1) << 7) & (f3(in1, in2, w12[{in2}]) >>> in1[0]));
      c13[0] = (w10 || 4'hf);
    end
    if (in2) begin
      c13 = ((in1[1:0] - in1) < (w10 ^~ 3'h4));
      c13[4:0] = ((w9 >> w12[3:1]) != (in2 | in1));
      c13 = (((~ in2) >> 3) >>> {in1[1], in1[0], w9[2]});
    end
    else begin
      c13 = (w10[w12[1]] ? in1 : in1);
    end
  end
  c13[3:1] = (f3(in2, w9, in1) | in1);
  c13 = f3(w12, w12, w10);
end
assign o0 = {w10};
assign o1 = c13[5];
assign o2 = (c13 || in2);
assign p0 = w10;
assign p1 = w12;
assign p2 = c13;
endmodule

module azar5(input wire  clk, input wire  srst, input wire [2:0] in1, input wire [3:0] in2, output wire [4:0] o0, output wire [4:0] o1, output wire [5:0] o2, output wire [3:0] o3, output wire [1:0] p0, output wire [2:0] p1, output wire [31:0] p2);
localparam [6:0] P3 = 7'd101;
localparam integer P4 = 2;
reg signed [1:0] r5; initial r5 = 2'sd3;
integer i8;
wire [2:0] w6;
genvar g7;
generate for (g7 = 0; g7 < 3; g7 = g7 + 1) begin : bg7
  if (g7 % 2 == 0) begin assign w6[g7] = in2[g7] ^ ($signed(1'h1)); end else begin assign w6[g7] = in2[0]; end
end endgenerate
always @(negedge clk) begin
  if (((in2 | 2) << {in2[3:0]})) begin
    r5 <= (((w6 ? P3 : in2) ? $signed(P3) : (P3 - in1)) >= in2);
  end
  else begin
    r5 <= P3;
    r5[1] <= (P3 ? in2[1] : in1[1:0]);
  end
end
integer k9;
always @* begin
  k9 = {w6[2:0]};
  if (in1[0]) k9 = k9 + ({r5[0], in1[2], in2[3], w6[2], r5[0], in1[1], r5[0], r5[0]} % 5'd4);
end
assign o0 = {3{in2[2]}};
assign o1 = (r5[0] <<< r5[0]);
assign o2 = ({2{r5[1:0]}} - ((k9 + P3) - (in2[k9[4:3]] >= in1)));
assign o3 = w6[0];
assign p0 = r5;
assign p1 = w6;
assign p2 = k9;
endmodule

module azar6(input wire  clk, input wire  rst_n, input wire [3:0] in1, input wire  in2, input wire [2:0] in3, output wire [19:0] o0, output wire  p0, output wire [6:0] p1, output wire [31:0] p2);
localparam [2:0] P4 = 3'h7;
reg [1:0] r5; initial r5 = 16;
reg signed  r6; initial r6 = 1'd1;
reg [2:0] m7 [0:1]; integer i8;
initial for (i8 = 0; i8 < 2; i8 = i8 + 1) m7[i8] = i8 * 76 + 5;
reg [49:0] m9 [0:7]; integer i10;
initial for (i10 = 0; i10 < 8; i10 = i10 + 1) m9[i10] = i10 * 33 + 5;
integer i13;
wire [6:0] w11;
genvar g12;
generate for (g12 = 0; g12 < 7; g12 = g12 + 1) begin : bg12
  if (g12 % 2 == 0) begin assign w11[g12] = in3[2] ^ (in3[0]); end else begin assign w11[g12] = {r6}; end
end endgenerate
always @(posedge clk or negedge rst_n) 
  if (~rst_n) begin
    r5 <= 2'sd0;
    r6 <= 16;
  end else begin
  r6 <= 4'd0;
  r5 <= ({4{in2}} << {r6});
  if (r5[1]) m9[w11[6:4]] <= ((100 && in2) !== (w11[0] - r6));
  end
integer k14;
always @* begin
  k14 = in2;
  if ({in2}) k14 = k14 + (w11[6:3] != r5[0]);
end
assign o0 = (m7[r5[1]] || (w11 || r5[1]));
assign p0 = r6;
assign p1 = w11;
assign p2 = k14;
endmodule

module azar7(input wire  in1, input wire  in2, input wire  in3, output wire signed  o0, output wire [6:0] o1, output wire [5:0] o2, output wire [4:0] p0, output wire [4:0] p1, output wire [31:0] p2);
localparam P4 = 7'so0;
localparam P5 = 4'd5;
reg signed [6:0] c6;
reg  c7;
integer i8;
always @* begin
  c6 = ((P4 << {in2}) ^ (in3 - in1));
  c7 = (c6 <= (in1 * in1));
  if ((16 * 1'so0)) begin
    c7 = $unsigned(c6);
    case ({c6[6], in2, c6[0]})
      3'd7, in3: begin
        c7 = in3;
      end
      3'd3: begin
        c7 = ((5'o20 - 6'so40) === (c6[c6[2:1]] || in2));
      end
      3'sd1: begin
        c6 = (in2 ^ in2);
      end
      default: begin
        c7 = (((in2 ~^ c7) && $signed(c7)) >= ((in1 ^ 2'so3) | (in2 >> c6[5:4])));
        c7 = {in2};
        c6[c6[5:3]] = (in2 >>> c6[6:3]);
      end
    endcase
  end
  else begin
    if ((c6[2:1] / 5'd16)) begin
      c7 = (+ in2);
    end
    else begin
      c6 = $signed(2'so2);
      c7 = $signed(in2);
    end
  end
end
wire [3:0] w9;
genvar g10;
generate for (g10 = 0; g10 < 4; g10 = g10 + 1) begin : bg10
  assign w9[g10] = c6[g10] ^ (in2);
end endgenerate
wire [0:4] w11 = {in1, c6};
wire [4:0] w12;
genvar g13;
generate for (g13 = 0; g13 < 5; g13 = g13 + 1) begin : bg13
  assign w12[g13] = c6[g13] | ((w11 & w9));
end endgenerate
integer k14;
always @* begin
  k14 = w12;
  if (w12[0]) k14 = k14 - c6;
end
assign o0 = ((+ (5'sb0 != 6'sd32)) - ((w11 - in1) ? (k14 - c7) : (2'h0 ^ 0)));
assign o1 = w12;
assign o2 = c7;
assign p0 = w11;
assign p1 = w12;
assign p2 = k14;
endmodule

module azar8(input wire [6:0] in1, input wire [0:2] in2, input wire [6:0] in3, input wire [2:0] in4, input wire [0:3] in5, output wire [3:0] o0, output wire [1:0] o1, output wire [1:0] p0, output wire [4:0] p1, output wire [4:0] p2);
function [5:0] f6;
  input [6:0] a7;
  reg [3:0] t8;
  integer i9;
  begin
    t8 = ((a7[5] ? a7 : a7) <<< 5);
    t8[2:0] = ((a7[5] || (t8[3:1] === a7)) ? t8[1:0] : $unsigned((a7 ^ t8[0])));
    f6 = ((a7[t8[0]] >> t8[3:2]) | (t8[1] - a7[6]));
  end
endfunction
reg [3:0] c10;
reg [1:0] c11;
integer i12;
always @* begin
  c10 = ({2{in1[5:0]}} & f6(in3[5:0]));
  c11 = (in1 * c10[c10[3:2]]);
  for (i12 = 0; i12 < 2; i12 = i12 + 1) c11[i12] = in1[i12] & (2'sd2 >>> 5);
  casez (in1)
    4'bz01?: begin
      if ((c10 * in2[0])) begin
        c11 = (c10[{c11[1:0]}] === c11[0]);
        {c10, c11[0]} = c11;
      end
    end
  endcase
end
reg [4:0] c13;
reg signed [4:0] c14;
integer i15;
always @* begin
  c13 = ((100 + in1) <<< 0);
  c14 = {3{in4}};
  c14 = ($unsigned((in1 ? in4 : in2)) << 9);
  c14 = ((f6(in3) && $unsigned(0)) ~^ in2);
  c13[{c11[1:0]}] = (in1 - in4);
end
assign o0 = {3{c14[3:0]}};
assign o1 = (((0 <= c14) >>> c10[3:2]) >= ((1'h1 && c11) ~^ (c11 !== in1)));
assign p0 = c11;
assign p1 = c13;
assign p2 = c14;
endmodule

module azar9(input wire [4:0] in1, input wire signed [6:0] in2, input wire signed [6:0] in3, input wire [0:5] in4, input wire signed [2:0] in5, output wire [3:0] o0, output wire [12:0] o1, output wire  p0, output wire [5:0] p1, output wire [31:0] p2);
localparam integer P6 = -9;
localparam P7 = 2'sh0;
localparam [6:0] P8 = 7'b1111111;
reg signed [6:0] c9;
integer i10;
always @* begin
  c9 = (in5[2:1] ? {in4[5], in3[6:3]} : (in5 & in2));
  casez (in4[0:3])
    4'b?011: begin
      casez (in4[2])
        1'bz, 1'b0: begin
          c9 = c9;
          c9 = (16 - (in1[3] === in3));
          c9 = (| (+ (in2 || in2)));
        end
        1'b0: begin
          c9 = {in5, in2};
        end
        1'b0, 1'b?: begin
          c9 = ((in2 || in1) >>> 9);
          c9 = (in4 & (in3 << in5[2:1]));
          c9 = P6;
        end
        1'b1, 1'b0: begin
          c9 = (in1 & 2);
          c9 = ($signed(in4) - c9);
          c9 = c9;
        end
        1'b0: begin
          c9 = c9[1];
        end
        default: begin
          c9 = $signed(((P8 + in4) ? (in4[0] && 3'b110) : (in5 ? 4'h0 : in4)));
          c9 = (P8 - in3);
          c9[2:0] = (in3[6:3] % 5'd1);
        end
      endcase
    end
    4'b??01, 4'b1??1: begin
      if (((P7 >> 4) ? (in3 & P8) : (3'd4 & in2))) begin
        c9 = (in1[in5[2:1]] & {in1[2:0]});
      end
    end
  endcase
  c9 = (- in5);
end
wire [5:0] w11;
assign w11 = (($unsigned(c9) & P8) <= (({c9[0], in2[6], in5[0], in5[2], c9[6], in5[1], in5[1], in2[6]} % 5'd4) - (1'd1 << in3[6:5])));
reg  c12;
reg signed  c13;
integer i14;
always @* begin
  c12 = (~ ($unsigned(in3)));
  c13 = {in1[4]};
  c12 = in1[3:1];
  c13 = ({3{in4}} >> 4);
end
wire signed [5:0] w15;
assign w15 = {in2[6:0], in3[2:0], in1[0]};
integer k16;
always @* begin
  k16 = (c9[in1[1:0]] ? (in1 <<< {c13}) : (in1 - 7'so100));
  if (c9[1]) k16 = k16 ^ (in4[in1[3]] + in5);
end
assign o0 = w11[5:1];
assign o1 = c12;
assign p0 = c13;
assign p1 = w15;
assign p2 = k16;
endmodule

module azar10(input wire  clk, input wire  rst_n, input wire [4:0] in1, input wire [5:0] in2, output wire [6:0] o0, output wire [2:0] p0, output wire [6:0] p1, output wire [6:0] p2);
localparam signed [1:0] P3 = 2'b0;
reg signed  r9 = 8;
reg [5:0] r10 = 6'h0;
reg [6:0] m11 [0:15]; integer i12;
initial for (i12 = 0; i12 < 16; i12 = i12 + 1) m11[i12] = i12 * 7 + 5;
reg [6:0] m13 [0:7]; integer i14;
initial for (i14 = 0; i14 < 8; i14 = i14 + 1) m13[i14] = i14 * 37 + 1;
integer i20;
reg signed [0:6] q21; initial q21 = 0;
reg [6:0] q22; initial q22 = 0;
function [1:0] f4;
  input [5:0] a5;
  input  a6;
  reg signed [4:0] t7;
  integer i8;
  begin
    t7 = 5'o37;
    t7 = {t7[3:2], a6};
    t7 = (((t7 >>> 4) | (t7 ^ t7[2:1])) - a6);
    f4 = a5;
  end
endfunction
wire [2:0] w15;
genvar g16;
generate for (g16 = 0; g16 < 3; g16 = g16 + 1) begin : bg16
  if (g16 % 2 == 0) begin assign w15[g16] = in2[g16] ^ ((in2 ? r10 : in2)); end else begin assign w15[g16] = r10[4]; end
end endgenerate
wire [2:0] w17;
assign w17 = {4{w15}};
wire signed [3:0] w18 = ((~ r9) - {w15, in2});
wire [2:0] w19 = (r9 != (! (- in1)));
always @(posedge clk) q21 <= m11[r10[3:0]];
always @(posedge clk or negedge rst_n) 
  if (~rst_n) begin
    r9 <= 1'b1;
    r10 <= 6'sd32;
  end else begin
  if ((P3[0] * w15)) begin
    r10[4:2] <= (w17 * w17[2:0]);
    r10 <= $unsigned(((w17 + in2) && $signed(w19[1:0])));
  end
  r10[5:1] <= ({1'd0, w19, 3'd5} ? ((r9 ~^ 1) ^~ (~ in1[3:1])) : ((in1 ~^ in1[1]) + {r10[1], w19}));
  r9 <= (! (~ 7'd0));
  if (in1[2]) m13[{w15[2:0]}] <= {w17[2:0], (w17 & in2)};
  if (w19[2]) q22 <= m11[in2[3:0]];
  end
assign o0 = in2;
assign p0 = w19;
assign p1 = q21;
assign p2 = q22;
endmodule

module azar11(input wire  clk, input wire  rst, input wire [1:0] in1, input wire signed [10:0] in2, output wire [2:0] o0, output wire signed [6:0] o1, output wire [4:0] p0, output wire [5:0] p1, output wire [6:0] p2);
localparam integer P3 = 6'h3f;
reg [1:0] r4; initial r4 = 2'h2;
reg [3:0] m5 [0:31]; integer i6;
initial for (i6 = 0; i6 < 32; i6 = i6 + 1) m5[i6] = i6 * 31 + 2;
reg [6:0] m7 [0:299]; integer i8;
initial for (i8 = 0; i8 < 300; i8 = i8 + 1) m7[i8] = i8 * 78 + 9;
integer i12;
reg [6:0] q13; initial q13 = 0;
reg signed [4:0] c9;
reg [5:0] c10;
integer i11;
always @* begin
  c9 = (in2[8:2] % 5'd8);
  c10 = ((c9 >= in1[0]) || {2{in2[9:3]}});
  c9 = (r4 || 6'sd0);
  c9[{r4[1:0]}] = {3{in2}};
  if (((in2 & in1) ? (in1 + r4) : (in2[4] + r4))) begin
    case ($signed(in2[0]))
      r4: begin
        c9[3:0] = ($unsigned(r4) - (r4 ? 31 : in2));
        c10 = m7[{r4[1], r4[0], in2[0], in2[4], r4[0], r4[1], r4[1], in2[7]}];
        c10 = in1;
      end
      2'd0, 2'sd3: begin
        c10 = $signed(r4);
        c10[{r4[1:0]} +: 1] = $unsigned(r4[0]);
        c9 = (r4 ? r4[1] : in2[7:4]);
      end
      2'd2: begin
        c10[in2[6:4] +: 3] = (~& {in2, in2[4:2]});
        c10 = $signed(r4[1]);
        c9 = (($signed(4'o0) || (in2 + in2)) << 2);
      end
      5'h18: begin
        c10[{in1[1:0]}] = (~| (in2[{in1[0], in1[0], in1[0]}] ? r4[in1[1]] : 6'sh0));
        {c9, c10[3:0]} = {(r4 ^ in2)};
      end
      100: begin
        c9[{r4[1], r4[0], in2[9]} +: 1] = {2{(r4 | r4)}};
        c9 = (m7[{in1[1], in1[0], in1[0], in2[1], in1[1], r4[1], in2[4], in2[5]}] + ((-35 + 4'o5) ? (in1 > 2'b10) : (3 > r4[1])));
        c9 = (((r4 ? in1[0] : r4) ^ $unsigned(in1)) == ((r4[0] + in1) >> {in2[7], r4[0]}));
      end
    endcase
  end
end
always @(posedge clk) begin
  r4 <= ((in1 ~^ (r4 != in1)) ? ((~ in1[1:0]) && {c10}) : (3'd3 - (in1 - c9[4:1])));
  if (r4[1]) q13 <= m7[in2[7:0]];
end
assign o0 = (6'sd11 | 1'h1);
assign o1 = q13[6];
assign p0 = c9;
assign p1 = c10;
assign p2 = q13;
endmodule

module azar12(input wire  in1, input wire [5:2] in2, output wire signed [2:0] o0, output wire [6:0] o1, output wire  p0, output wire [4:0] p1, output wire [5:0] p2);
reg  c3;
reg  c4;
reg [4:0] c5;
integer i6;
always @* begin
  c3 = ((in1 + in1) === in2);
  c4 = ((5 >> 9) & (in2 === in2[4:3]));
  c5 = c3;
  if (((in2 ? in2[in2[5] + 2] : in2[2]) >= 1'b1)) begin
    if ((in1 >>> {in2[4], in1, in1})) begin
      c5 = (((in2 + in1) !== (& in1)) ^ (in1 & in2[4]));
    end
    {c5, c4} = ((~& (-11 > in1)) >> 8);
    if (in2[5:4]) begin
      c3 = (in2[in2[3] + 2] && in2[5]);
      c3 = in2[5];
      c4 = (((in2 >> {in1}) === {in2}) | ((in1 < 16) ? (in2[3] ? in1 : in1) : 2));
    end
  end
  else begin
    case (in2[4:2])
      3'd5: begin
        c3 = (((| 2) - (in2 <<< 7)) ~^ (2'b0 && in2));
      end
      default: begin
        c3 = {in2, in2[5:3], in1};
        c3 = (((in1 ^ in1) ? (in2[in2[5:4] + 2] >= in1) : $signed(in1)) < 6'sd63);
      end
    endcase
    if (($signed(in1) ? (in2[3] > 2'o3) : (in1 || 2'd0))) begin
      c5 = (in2[2] ^~ in1);
      c4 = (in1 || (~^ (in1 && in1)));
      c4 = (((in2 && in1) === in1) ? 7 : ($signed(in1) ? (in2 ^ in2[2]) : 5'b11001));
    end
    else begin
      c4 = {2{(in1 ^ in2)}};
      c5 = ({1{in2[5:2]}} ? 1'o1 : (~ (& in2[4:2])));
    end
    casex ({in2[5:2]})
      4'b10x0: begin
        c4 = (in2[in2[3] + 3 -: 2] < in2);
        c4 = (in2[{in1, in2[4]} + 2] && in2);
        c5 = (in2[in2[4:3] + 2] + (in2[5:3] + in2));
      end
      4'b111x: begin
        c3 = {3{in1}};
      end
    endcase
  end
end
wire [5:0] w7;
assign w7 = (({in1, in1, in1} + in1) & (^ (in1 >>> 0)));
assign o0 = in2;
assign o1 = (((w7 + in1) ? (in1 - c4) : (c5 ^~ c3)) ? c4 : in2);
assign p0 = c4;
assign p1 = c5;
assign p2 = w7;
endmodule

module azar13(input wire [4:9] in1, input wire [4:0] in2, input wire signed [2:0] in3, input wire [0:1] in4, input wire [0:6] in5, output wire [5:0] o0, output wire signed [2:0] o1, output wire signed [5:0] o2, output wire [5:0] o3, output wire [3:0] p0, output wire  p1, output wire [1:0] p2);
localparam integer P6 = 3'b100;
localparam integer P7 = 4'd15;
localparam P8 = 1'sh1;
function signed [1:0] f9;
  input signed [1:0] a10;
  reg [4:0] t11;
  integer i12;
  begin
    t11 = 4'hf;
    for (i12 = 0; i12 < 5; i12 = i12 + 2) t11[i12] = {t11[1]} | (t11 ? t11[3] : a10);
    case (t11[2:0])
      7'o100, 3'd4: begin
        if ((a10 + (a10 || a10))) begin
          t11 = (t11 ? a10 : a10);
        end
      end
      default: begin
        if ((~& {t11[3:0], t11})) begin
          t11[4:0] = (t11[3] - (a10 - a10[1]));
          t11 = 2'h3;
        end
        else begin
          t11 = (a10[1:0] ? (t11 >>> t11[2:0]) : (a10[t11[2]] ? t11 : a10));
          t11[t11[2]] = (a10 !== (t11 >>> {t11[4], a10[1], t11[2], t11[0]}));
        end
        for (i12 = 0; i12 < 5; i12 = i12 + 1) t11[i12] = a10[1] | (t11[3:1] ? t11 : t11[4:1]);
        t11[4] = (t11 + (t11 >> t11[4:2]));
      end
    endcase
    f9 = {t11[4:3], a10};
  end
endfunction
wire [2:0] w13;
assign w13 = ((in2[in2[4] +: 4] ^ (in2 & in5)) ^~ ($signed(in3) + (in2 ^ in4[in2[1]])));
wire signed [3:0] w14;
assign w14 = (4'b1000 | (in5 | (~ in3)));
wire  w15 = (((in4 ? in1 : P7) ^ (in4[1] << 2)) + in1[7]);
wire [1:0] w16 = {in4, in2, 5'd3};
assign o0 = (w15 !== (w16 - w13));
assign o1 = $signed((w16[0] <= w15));
assign o2 = in4;
assign o3 = w14[3];
assign p0 = w14;
assign p1 = w15;
assign p2 = w16;
endmodule

module gcd(input clk, rst, go, input [7:0] a, b, output reg [7:0] x, y, output listo);
  initial begin x = 0; y = 0; end
  assign listo = y == 0;
  always @(posedge clk) if (rst) begin x <= 0; y <= 0; end else if (go) begin x <= a; y <= b; end
    else if (y != 0) begin x <= y; y <= x % y; end
endmodule

module sdiv(input signed [7:0] a, input signed [4:0] b, input [11:0] n, output signed [7:0] q, r, output signed [11:0] w, output [3:0] c, d, u, output signed [7:0] h);
  wire signed [4:0] bs = b == 0 ? 5'sd1 : b;
  assign q = a / bs, r = a % bs, w = a / bs + a % bs;
  assign c = n / 100 % 10, d = n / 10 % 10, u = n % 10, h = a / 2 - (a >>> 1);
endmodule

module regs4r(input clk, rst, we, input [4:0] wa, ra0, ra1, ra2, ra3, input [39:0] wd, output [39:0] r0, r1, output reg [39:0] r2, output signed [7:0] r3);
  reg signed [39:0] m [0:31]; integer i; initial for (i=0;i<32;i=i+1) m[i] = {i[7:0], 32'hdead0000 + i};
  always @(posedge clk) if (we) m[wa] <= wd;
  assign r0 = m[ra0], r1 = ra1 == 0 ? 0 : m[ra1], r3 = m[ra3] >>> 32;
  initial r2 = 0; always @(posedge clk) if (rst) r2 <= 0; else r2 <= m[ra2];
endmodule

module be512(input clk, input [2:0] be, input [9:0] a, b, c, input [23:0] d, output [23:0] q, output reg [23:0] p, output [7:0] r);
  reg [23:0] m [0:599]; integer i, k; initial begin p = 0; for (i=0;i<600;i=i+1) m[i] = i * 24'h010305; end
  wire [9:0] ax = a % 10'd600, bx = b % 10'd600, cx = c % 10'd600;
  always @(posedge clk) begin for (k=0;k<3;k=k+1) if (be[k]) m[ax][8*k +: 8] <= d[8*k +: 8]; p <= m[bx]; end
  assign q = m[ax], r = m[cx][15:8];
endmodule

module regmem(input clk, input rst_n, input we, re, input [2:0] wa, ra, input [12:0] d, output reg [12:0] q, output [12:0] a, b, c, output [3:0] cnt);
  reg [12:0] m [1:6]; integer i; reg [3:0] n;
  initial begin n = 0; q = 0; for (i=1;i<=6;i=i+1) m[i] = 100*i; end
  wire [2:0] w = wa % 6 + 1, r = ra % 6 + 1;
  always @(posedge clk or negedge rst_n) if (!rst_n) begin n <= 0; q <= 0; for (i=1;i<=6;i=i+1) m[i] <= i; end
    else begin if (we) begin m[w] <= d; m[r][3:0] <= d[12:9]; n <= n + 1; end if (re) q <= m[r]; end
  assign a = m[r], b = m[3], c = m[w] ^ m[r], cnt = n;
endmodule

module memsigno(input clk, we, wh, input [2:0] a, b, input s, input signed [3:0] d, output reg [11:0] q, output [11:0] y, output signed [3:0] z);
  // Escritura parcial con extensión de signo y dirección con más valores que palabras.
  reg [11:0] m [0:5]; integer i; initial begin q = 0; for (i = 0; i < 6; i = i + 1) m[i] = i * 83 + 9; end
  wire [2:0] w = a % 6, r = b % 6;
  always @(posedge clk) begin if (we) m[w][5:0] <= $signed(s); if (wh) m[w][11:6] <= d; q <= m[r]; end
  assign y = m[r], z = $signed(m[w][9:6]) >>> 1;
endmodule

module latch2(input g, h, clr, input [4:0] d, output reg [4:0] q, output reg signed [3:0] s, output [4:0] t);
  initial begin q = 5'b10110; s = -3; end
  always @* if (g) q = d; else if (h) q[1:0] = d[4:3];
  always @(*) if (clr) s = 0; else if (h & ~g) s = d;
  assign t = q ^ s;
endmodule

module satura #(parameter W = 8, N = 5)(input signed [W-1:0] x, output reg signed [N-1:0] y, output ov);
  assign ov = x > $signed({1'b0,{(N-1){1'b1}}}) || x < $signed({1'b1,{(N-1){1'b0}}});
  always @* if (ov) y = {x[W-1], {(N-1){~x[W-1]}}}; else y = x[N-1:0];
endmodule
module conexiones(input signed [6:0] a, b, input [3:0] u, v, output signed [4:0] y0, y1, output signed [9:0] y2, output y3, output [2:0] o, output [3:0] y4, y5);
  satura s0(.x(a + b), .y(y0), .ov(o[0]));
  satura #(.W(9)) s1(a - b, y1, o[1]);
  satura #(.W(4), .N(3)) s2(.x(a * b), .y(y2), .ov(o[2]));
  satura #(.W(12), .N(4)) s3(.x({u, v} + 8'd200), .y(y4), .ov(y3));
  satura #(.W(12), .N(4)) s4(.x(u ? ~v : -a), .y(y5), .ov());
endmodule

module funcs(input [15:0] x, input [3:0] n, output [4:0] pc, output [15:0] rev, output [3:0] lz, output [15:0] rot, output signed [8:0] med);
  function [4:0] pop(input [15:0] v); integer i; begin pop = 0; for (i=0;i<16;i=i+1) pop = pop + v[i]; end endfunction
  function [15:0] rv; input [15:0] v; integer i; for (i=0;i<16;i=i+1) rv[i] = v[15-i]; endfunction
  function [3:0] clz(input [15:0] v); integer i; begin clz = 15; for (i=0;i<16;i=i+1) if (v[i]) clz = 15 - i; end endfunction
  function signed [8:0] avg(input signed [7:0] a, b); avg = (a + b) >>> 1; endfunction
  assign pc = pop(x), rev = rv(x), lz = clz(x), rot = (x << n) | (x >> (16 - n)), med = avg(x[7:0], x[15:8]);
endmodule

module membloq(input clk, we, input [2:0] a, b, input [7:0] d, output reg [7:0] q, r, output [7:0] y);
  reg [7:0] m [0:7]; integer i; initial begin q = 0; r = 0; for (i = 0; i < 8; i = i + 1) m[i] = i * 17; end
  always @(posedge clk) begin q = m[a]; if (we) m[a] = d; r = m[b]; if (we) m[b] = r + q; end
  assign y = m[a];
endmodule

module mediana(input clk, input en, input [3:0] x, output [3:0] mx, output reg [3:0] med, output [6:0] sum);
  reg [3:0] w [0:4]; reg [3:0] t [0:4]; reg [3:0] k; reg [6:0] ac; integer i, j;
  initial begin for (i = 0; i < 5; i = i + 1) begin w[i] = 0; t[i] = 0; end med = 0; end
  always @(posedge clk) if (en) begin w[0] <= x; for (i = 1; i < 5; i = i + 1) w[i] <= w[i-1]; end
  always @(posedge clk) begin
    for (i = 0; i < 5; i = i + 1) t[i] = w[i];
    for (i = 0; i < 4; i = i + 1) for (j = 0; j < 4 - i; j = j + 1) if (t[j] > t[j+1]) begin k = t[j]; t[j] = t[j+1]; t[j+1] = k; end
    med <= t[2];
  end
  assign sum = w[0] + w[1] + w[2] + w[3] + w[4], mx = t[4];
endmodule

module adelanto(input clk, we, wp, input [3:0] a, b, input [9:0] d, output reg [9:0] q, r, output reg [4:0] s, output [9:0] y);
  reg [9:0] m [0:15]; reg [9:0] h; integer i;
  initial begin q = 0; r = 0; s = 0; for (i = 0; i < 16; i = i + 1) m[i] = i * 61; end
  always @(posedge clk) begin
    h = m[a];
    if (we) m[a] = d + h; else if (wp) m[a][6:2] = d[4:0];
    q <= m[a];
    r <= m[b] ^ h;
    if (m[b] > m[a]) s <= m[4'd5];
  end
  assign y = m[b];
endmodule
