// ============================================================================
//  semaforo : máquina de estados de un cruce con botón para peatones
// ============================================================================
//  Ciclo:  VERDE -> AMBAR -> ROJO (cruzan los peatones) -> ESPERA (todo rojo) -> VERDE
//
//  Las duraciones se miden en ciclos de reloj y son muy cortas para poder seguirlas
//  ejecutando paso a paso; auméntalas si haces correr el reloj deprisa.
//
//  Si un peatón pulsa BTN[0] la petición queda memorizada y el verde de los coches se
//  acorta a T_CORTE ciclos.
//
//  LED[0] rojo, LED[1] ámbar, LED[2] verde de los coches
//  LED[4] rojo, LED[5] verde de los peatones
//  LED[7] petición de peatón pendiente
//  Visualizador: estado en el primer dígito, cuenta atrás (hexadecimal) en los dos últimos.
// ============================================================================
module semaforo #(
    parameter T_VERDE  = 8'd8,     // cada duración: de 1 a 255 ciclos
    parameter T_AMBAR  = 8'd3,
    parameter T_ROJO   = 8'd6,
    parameter T_ESPERA = 8'd2,
    parameter T_CORTE  = 8'd2
) (
    input  wire        clk,
    input  wire        rst,        // reset síncrono
    input  wire        peaton,
    output reg  [7:0]  led,
    output wire [15:0] seg_val
);
    localparam VERDE  = 2'd0;
    localparam AMBAR  = 2'd1;
    localparam ROJO   = 2'd2;
    localparam ESPERA = 2'd3;

    reg [1:0] estado;
    reg [7:0] cuenta;              // ciclos que faltan para cambiar de estado
    reg       peticion;

    // Lógica combinacional: estado siguiente y lo que durará.
    reg [1:0] siguiente;
    reg [7:0] duracion;
    always @(*) begin
        case (estado)
            VERDE:   begin siguiente = AMBAR;  duracion = T_AMBAR;  end
            AMBAR:   begin siguiente = ROJO;   duracion = T_ROJO;   end
            ROJO:    begin siguiente = ESPERA; duracion = T_ESPERA; end
            default: begin siguiente = VERDE;  duracion = T_VERDE;  end
        endcase
    end

    // Registros: estado, cuenta atrás y petición.
    always @(posedge clk) begin
        if (rst) begin
            estado   <= VERDE;
            cuenta   <= T_VERDE;
            peticion <= 1'b0;
        end else begin
            // Mientras los peatones cruzan, la petición ya está atendida.
            peticion <= (estado == ROJO) ? 1'b0 : (peticion | peaton);

            if (cuenta <= 8'd1) begin
                estado <= siguiente;
                cuenta <= duracion;
            end else if ((estado == VERDE) && peticion && (cuenta > T_CORTE)) begin
                cuenta <= T_CORTE;
            end else begin
                cuenta <= cuenta - 8'd1;
            end
        end
    end

    // Salidas: dependen solo de los registros (máquina de Moore).
    always @(*) begin
        led    = 8'h00;
        led[7] = peticion;
        case (estado)
            VERDE:   begin led[2] = 1'b1; led[4] = 1'b1; end
            AMBAR:   begin led[1] = 1'b1; led[4] = 1'b1; end
            ROJO:    begin led[0] = 1'b1; led[5] = 1'b1; end
            default: begin led[0] = 1'b1; led[4] = 1'b1; end
        endcase
    end

    assign seg_val = {2'b00, estado, 4'h0, cuenta};

    initial begin
        estado   = VERDE;
        cuenta   = T_VERDE;
        peticion = 1'b0;
    end
endmodule
