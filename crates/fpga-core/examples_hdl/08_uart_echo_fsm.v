// ============================================================================
//  uart_echo_fsm : receptor y transmisor serie (UART 8N1) con eco en mayúsculas
// ============================================================================
//  Todo lo que llega por UART_RX se devuelve por UART_TX, con las letras a-z convertidas en
//  A-Z. En una UART no viaja el reloj: ambos extremos acuerdan cuánto dura un bit (aquí 8
//  ciclos) y el flanco de bajada del bit de arranque marca el origen de tiempos.
//
//          ______            ____ ____     ____ __________
//   línea        |__________|____X____X...X____|              8 bits de datos (primero el
//           reposo  arranque  d0   d1       d7   parada        menos significativo), sin
//                      ^       ^    ^       ^      ^           paridad y 1 de parada
//
//  Las flechas son las muestras del receptor: caen en el CENTRO de cada bit, donde la línea
//  ya es estable aunque los relojes de los dos extremos difieran un poco (hasta un 3 %).
//
//     UART_RX --> receptor --> a mayúsculas --> FIFO de 16 bytes --> transmisor --> UART_TX
//
//  La FIFO (un bloque BRAM) absorbe la diferencia de ritmo: los bytes pueden llegar pegados
//  uno a otro sin que se pierda ninguno. Si además llegan un poco más deprisa de lo que salen,
//  por ejemplo con paradas de 7 ciclos, aguanta ráfagas de unos 1200 bytes antes de llenarse.
//
//  LED[7:0]  último byte recibido         LED[15:8] cuántos se han recibido
//  Visualizador: código ASCII recibido en los dos primeros dígitos y enviado en los últimos
// ============================================================================
module uart_echo_fsm #(
    parameter CYCLES_PER_BIT = 8   // de 4 a 1023; con un reloj de 100 MHz, 868 = 115200 baudios
) (
    input  wire        clk,
    input  wire        rst,        // reset síncrono
    input  wire        uart_rx,
    output wire        uart_tx,
    output wire [15:0] led,
    output wire [15:0] seg_val
);
    // ----------------------------------------------------------------- Recepción
    wire [7:0] rx_dato;
    wire       rx_listo;           // vale 1 durante un ciclo por byte correcto
    receptor #(.CYCLES_PER_BIT(CYCLES_PER_BIT)) u_rx (
        .clk(clk), .rst(rst), .linea(uart_rx), .dato(rx_dato), .listo(rx_listo)
    );

    // --------------------------------------------------------------- Procesamiento
    // En ASCII, una minúscula y su mayúscula solo se diferencian en el bit 5.
    wire       es_minuscula;
    wire [7:0] eco;
    assign es_minuscula = (rx_dato >= "a") && (rx_dato <= "z");
    assign eco          = {rx_dato[7:6], rx_dato[5] & ~es_minuscula, rx_dato[4:0]};

    reg [7:0] recibido, enviado, total;
    always @(posedge clk) begin
        if (rst) begin
            recibido <= 8'h00;
            enviado  <= 8'h00;
            total    <= 8'd0;
        end else if (rx_listo) begin
            recibido <= rx_dato;
            enviado  <= eco;
            total    <= total + 8'd1;
        end
    end

    assign led     = {total, recibido};
    assign seg_val = {recibido, enviado};

    // ---------------------------------------------------------------------- FIFO
    // Los punteros tienen un bit más que la dirección para distinguir vacía de llena.
    reg  [7:0] fifo [0:15];
    reg  [4:0] escribe, lee;
    wire       vacia, llena, tx_toma;
    assign vacia = (escribe == lee);
    assign llena = (escribe == {~lee[4], lee[3:0]});

    always @(posedge clk) begin
        if (rst) begin
            escribe <= 5'd0;
            lee     <= 5'd0;
        end else begin
            if (rx_listo && !llena) escribe <= escribe + 5'd1;
            if (tx_toma)            lee     <= lee + 5'd1;
        end
    end

    always @(posedge clk)
        if (rx_listo && !llena)
            fifo[escribe[3:0]] <= eco;

    // --------------------------------------------------------------- Transmisión
    transmisor #(.CYCLES_PER_BIT(CYCLES_PER_BIT)) u_tx (
        .clk(clk), .rst(rst), .dato(fifo[lee[3:0]]), .hay_dato(!vacia), .toma(tx_toma), .linea(uart_tx)
    );

    integer i;
    initial begin
        recibido = 8'h00;
        enviado  = 8'h00;
        total    = 8'd0;
        escribe  = 5'd0;
        lee      = 5'd0;
        for (i = 0; i < 16; i = i + 1)
            fifo[i] = 8'h00;
    end
endmodule

// Receptor: REPOSO -> ARRANQUE -> DATOS (x8) -> PARADA -> REPOSO
module receptor #(
    parameter CYCLES_PER_BIT = 8
) (
    input  wire       clk,
    input  wire       rst,
    input  wire       linea,
    output reg  [7:0] dato,
    output reg        listo
);
    localparam REPOSO   = 2'd0;
    localparam ARRANQUE = 2'd1;
    localparam DATOS    = 2'd2;
    localparam PARADA   = 2'd3;

    // La línea cambia cuando quiere, no con nuestro reloj: dos biestables en serie evitan que
    // un valor metaestable llegue a la máquina de estados. El tercero sirve para ver el flanco.
    reg sinc1, sinc2, previo;
    always @(posedge clk) begin
        sinc1  <= linea;
        sinc2  <= sinc1;
        previo <= sinc2;
    end

    reg [1:0] estado;
    reg [9:0] cuenta;              // ciclos que faltan para la próxima muestra
    reg [2:0] indice;              // bit de datos que se espera

    always @(posedge clk) begin
        listo <= 1'b0;
        if (rst) begin
            estado <= REPOSO;
        end else if (estado == REPOSO) begin
            // Hace falta un flanco: una línea rota, siempre a 0, no arranca nada.
            if (previo && !sinc2) begin
                estado <= ARRANQUE;
                cuenta <= CYCLES_PER_BIT / 2 - 1;
            end
        end else if (cuenta != 10'd0) begin
            cuenta <= cuenta - 10'd1;
        end else begin
            // Centro de un bit. La muestra siguiente es justo un bit después.
            cuenta <= CYCLES_PER_BIT - 1;
            case (estado)
                ARRANQUE: begin
                    indice <= 3'd0;
                    estado <= sinc2 ? REPOSO : DATOS;    // si ya no vale 0, era un parásito
                end
                DATOS: begin
                    dato   <= {sinc2, dato[7:1]};        // llega primero el bit 0
                    indice <= indice + 3'd1;
                    if (indice == 3'd7)
                        estado <= PARADA;
                end
                default: begin
                    // Sin esperar al final del bit de parada: el siguiente byte puede ir pegado.
                    listo  <= sinc2;                     // parada a 0: byte erróneo, se descarta
                    estado <= REPOSO;
                end
            endcase
        end
    end

    initial begin
        {sinc1, sinc2, previo} = 3'b111;                 // la línea en reposo vale 1
        estado = REPOSO;
        cuenta = 10'd0;
        indice = 3'd0;
        dato   = 8'h00;
        listo  = 1'b0;
    end
endmodule

// Transmisor: REPOSO -> ARRANQUE -> DATOS (x8) -> PARADA -> REPOSO, o ARRANQUE si hay más
module transmisor #(
    parameter CYCLES_PER_BIT = 8
) (
    input  wire       clk,
    input  wire       rst,
    input  wire [7:0] dato,
    input  wire       hay_dato,
    output wire       toma,        // 1: 'dato' se copia en este ciclo y puede cambiar
    output reg        linea
);
    localparam REPOSO   = 2'd0;
    localparam ARRANQUE = 2'd1;
    localparam DATOS    = 2'd2;
    localparam PARADA   = 2'd3;

    reg  [1:0] estado;
    reg  [9:0] cuenta;             // ciclos que le quedan al bit actual
    reg  [2:0] indice;
    reg  [7:0] resto;              // bits que faltan por enviar
    wire       fin_bit;
    assign fin_bit = (cuenta == 10'd0);

    // Tras un bit de parada completo se enlaza con el byte siguiente sin pasar por REPOSO.
    assign toma = hay_dato && ((estado == REPOSO) || ((estado == PARADA) && fin_bit));

    always @(posedge clk) begin
        if (rst) begin
            estado <= REPOSO;
            linea  <= 1'b1;
        end else if (toma) begin
            estado <= ARRANQUE;
            cuenta <= CYCLES_PER_BIT - 1;
            resto  <= dato;
            linea  <= 1'b0;
        end else if (!fin_bit) begin
            cuenta <= cuenta - 10'd1;
        end else begin
            cuenta <= CYCLES_PER_BIT - 1;
            case (estado)
                ARRANQUE: begin
                    estado <= DATOS;
                    indice <= 3'd0;
                    linea  <= resto[0];
                    resto  <= {1'b1, resto[7:1]};        // el 1 que entra será la parada
                end
                DATOS: begin
                    indice <= indice + 3'd1;
                    linea  <= resto[0];
                    resto  <= {1'b1, resto[7:1]};
                    if (indice == 3'd7)
                        estado <= PARADA;
                end
                default: begin
                    estado <= REPOSO;                    // la línea ya está a 1
                    cuenta <= 10'd0;
                end
            endcase
        end
    end

    initial begin
        estado = REPOSO;
        cuenta = 10'd0;
        indice = 3'd0;
        resto  = 8'h00;
        linea  = 1'b1;
    end
endmodule
