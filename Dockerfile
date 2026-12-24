# syntax=docker/dockerfile:1
FROM rust:1-slim-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
COPY web web
RUN cargo build --release --locked --bin fpga-studio

FROM debian:bookworm-slim
RUN useradd --system --uid 10001 --no-create-home --shell /usr/sbin/nologin fpga
COPY --from=build /src/target/release/fpga-studio /usr/local/bin/fpga-studio
USER 10001
EXPOSE 8080
# El propio binario comprueba /api/health: la imagen no necesita curl ni wget.
HEALTHCHECK --interval=30s --timeout=3s --start-period=5s --retries=3 \
    CMD ["fpga-studio", "healthcheck", "--port", "8080"]
ENTRYPOINT ["fpga-studio"]
CMD ["serve", "--host", "0.0.0.0", "--port", "8080"]
