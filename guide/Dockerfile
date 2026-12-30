# The guide in a small container. Build it from the top of the repository:
#   docker build -f guide/Dockerfile -t sidekid-guide .
# Pinned to exactly these versions. Renew both when you update the guide.
FROM rust:1-slim-trixie@sha256:80ef3a39857119e38e07dec5b547e64e0834a0454a94786fd3b4addf82d18f97 AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p sidekid-guide

# Nothing in here but the program itself: no shell, no package manager, and not as root.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:147226966a55b5d45e282d5c504872f2b0abcc2ef2a3a7eba44f8e175f872bdd
COPY --from=build /src/target/release/sidekid-guide /sidekid-guide
COPY --from=build /src/LICENSE /src/NOTICE.md /
EXPOSE 3340
USER nonroot
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s CMD ["/sidekid-guide", "healthy"]
ENTRYPOINT ["/sidekid-guide"]
