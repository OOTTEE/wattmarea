FROM docker.io/library/node:24-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM docker.io/library/rust:1-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
# Compila primero las dependencias para aprovechar la caché.
RUN mkdir src && echo 'fn main() {}' > src/main.rs && touch src/lib.rs && cargo build --release --locked && rm -r src
COPY migrations ./migrations
COPY assets ./assets
COPY src ./src
RUN touch src/main.rs src/lib.rs && cargo build --release --locked

FROM docker.io/library/debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends ca-certificates && rm -rf /var/lib/apt/lists/*
COPY --from=build /src/target/release/wattmarea /usr/local/bin/wattmarea
COPY --from=web /web/dist /app/web
USER 65534:65534
ENV BIND=0.0.0.0:8090 WEB_DIR=/app/web
# Devuelve al sistema los 19 MiB de cada contraseña comprobada. Sin esto, glibc los retiene en cada hilo.
ENV MALLOC_MMAP_THRESHOLD_=1048576
EXPOSE 8090
CMD ["wattmarea"]
