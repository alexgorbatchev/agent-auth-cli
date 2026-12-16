# The hub owns an isolated Codex instance per fleet approval. Extract only the native binary.
FROM --platform=$BUILDPLATFORM busybox:1.37.0@sha256:5b0da975d434fb4475a57a353c505122dffbe8b066b7414a3a4391e20bc41028 AS unpack
RUN mkdir -p /state/private && chmod 0700 /state/private
ADD --checksum=sha256:d17f227e4df5da1600391338865ce0f3055211760a36688f816941d58232d8dc https://raw.githubusercontent.com/openai/codex/rust-v0.177.3/LICENSE /licenses/LICENSE
ADD --checksum=sha256:9d71575ecfd9a843fc1677b0efb08053c6ba9fd686a0de1a6f5382fd3c220915 https://raw.githubusercontent.com/openai/codex/rust-v0.177.3/NOTICE /licenses/NOTICE

FROM unpack AS codex-amd64
ADD --checksum=sha256:bd983f2a0525cef736287e86eccc741b51867252eea891ecc2967ad6c83e191a https://github.com/openai/codex/releases/download/rust-v0.177.3/codex-x86_64-unknown-linux-musl.tar.gz /codex.tar.gz
RUN tar xzf /codex.tar.gz && mv codex-x86_64-unknown-linux-musl /codex

FROM unpack AS codex-arm64
ADD --checksum=sha256:88db59695c8cf9637ae9ac9978e037d969d11c1d862f7e26847af44803746080 https://github.com/openai/codex/releases/download/rust-v0.177.3/codex-aarch64-unknown-linux-musl.tar.gz /codex.tar.gz
RUN tar xzf /codex.tar.gz && mv codex-aarch64-unknown-linux-musl /codex

FROM codex-${TARGETARCH} AS native

# Image for `agent-auth dashboard hub`. The release workflow builds it from the release's Linux
# binaries, staged as dist/linux-<arch>/agent-auth; nothing is compiled here.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:46bae1955087b0be4992274c775bbc94896c664fad4a45c0ab0cbbb6d4cf47ea

ARG TARGETARCH
COPY --from=unpack --chown=65532:65532 /state/ /data/
COPY --from=native --chmod=0755 /codex /usr/local/bin/codex
COPY --from=native --chmod=0644 /licenses/ /usr/share/licenses/codex/
COPY --chmod=0755 dist/linux-${TARGETARCH}/agent-auth /usr/local/bin/agent-auth
COPY LICENSE /usr/share/licenses/agent-auth/LICENSE
COPY src/dashboard/ui/fonts/LICENSE.txt /usr/share/licenses/agent-auth/LICENSE-MapleMono.txt

USER 65532:65532
# 7880: the page. 7881: machine connections.
EXPOSE 7880 7881
ENTRYPOINT ["/usr/local/bin/agent-auth"]
CMD ["dashboard", "hub", "--machines", "/config/machines", "--listen", "0.0.0.0:7880", "--connect-listen", "0.0.0.0:7881"]
