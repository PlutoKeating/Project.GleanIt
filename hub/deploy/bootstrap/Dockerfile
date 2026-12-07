# syntax=docker/dockerfile:1
# SPDX-License-Identifier: AGPL-3.0-only
# Build context: hub/
ARG GO_VERSION=1.26
FROM --platform=$BUILDPLATFORM golang:${GO_VERSION} AS build
ARG TARGETOS=linux
ARG TARGETARCH
WORKDIR /src
COPY go.mod go.sum ./
COPY cmd/gleanit-bootstrap ./cmd/gleanit-bootstrap
COPY internal/bootstrap ./internal/bootstrap
COPY internal/relay ./internal/relay
RUN CGO_ENABLED=0 GOOS=${TARGETOS} GOARCH=${TARGETARCH} \
    go build -trimpath -ldflags "-s -w" -o /out/gleanit-bootstrap ./cmd/gleanit-bootstrap

FROM scratch
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/ca-certificates.crt
COPY --from=build /out/gleanit-bootstrap /usr/local/bin/gleanit-bootstrap
USER 65532:65532
ENV GLEANIT_BOOTSTRAP_ADDR=0.0.0.0:8443
EXPOSE 8443/tcp 7842/udp
HEALTHCHECK --interval=30s --timeout=5s --start-period=5s --retries=3 \
    CMD ["/usr/local/bin/gleanit-bootstrap", "healthcheck"]
ENTRYPOINT ["/usr/local/bin/gleanit-bootstrap"]
