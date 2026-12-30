# syntax=docker/dockerfile:1
# Keep the Rust version the same as rust-toolchain.toml.
FROM rust:1.97.1-slim-trixie@sha256:8e8cf8f7fd54a2d23d5a743b3a03f56e26b6c774276c33fa0595111704ebb15c AS build
WORKDIR /build
COPY . .
RUN --mount=type=cache,target=/usr/local/cargo/registry \
    --mount=type=cache,target=/build/target \
    cargo build --release --locked --package crucible-engine \
    && cp target/release/crucible-engine /crucible-engine

FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
COPY --from=build /crucible-engine /usr/local/bin/crucible-engine
USER 65532:65532
EXPOSE 8080
ENTRYPOINT ["crucible-engine"]
CMD ["serve", "--listen", "0.0.0.0:8080"]
