# syntax=docker/dockerfile:1
# The in-cluster change recorder: one static musl binary on an empty image.
# Build context is apps/timeline.
FROM rust:1.100-alpine AS build
RUN apk add --no-cache musl-dev
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked --features server --bin rigel-timeline \
 && cp target/release/rigel-timeline /rigel-timeline

FROM scratch
COPY --from=build /rigel-timeline /rigel-timeline
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["/rigel-timeline"]
CMD ["--data", "/data", "--port", "8080"]
