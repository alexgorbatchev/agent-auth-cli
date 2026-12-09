# Image for `agent-auth dashboard hub`. The release workflow builds it from the release's Linux
# binaries, staged as dist/linux-<arch>/agent-auth; nothing is compiled here.
FROM gcr.io/distroless/cc-debian13:nonroot@sha256:46bae1955087b0be4992274c775bbc94896c664fad4a45c0ab0cbbb6d4cf47ea

ARG TARGETARCH
COPY --chmod=0755 dist/linux-${TARGETARCH}/agent-auth /usr/local/bin/agent-auth
COPY LICENSE /usr/share/licenses/agent-auth/LICENSE
COPY src/dashboard/ui/fonts/LICENSE.txt /usr/share/licenses/agent-auth/LICENSE-MapleMono.txt

USER 65532:65532
# 7880: the page. 7881: machine connections.
EXPOSE 7880 7881
ENTRYPOINT ["/usr/local/bin/agent-auth"]
CMD ["dashboard", "hub", "--machines", "/config/machines", "--listen", "0.0.0.0:7880", "--connect-listen", "0.0.0.0:7881"]
