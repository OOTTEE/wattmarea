FROM docker.io/library/node:24-slim AS web
WORKDIR /web
COPY web/package.json web/package-lock.json ./
RUN npm ci
COPY web/ ./
RUN npm run build

FROM docker.io/library/rust:1-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
# Builds the dependencies first to make use of the cache.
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
# Returns the 19 MiB of each checked password to the system. Without this, glibc keeps them in each thread.
ENV MALLOC_MMAP_THRESHOLD_=1048576
EXPOSE 8090
CMD ["wattmarea"]
