# Build context is the REPO ROOT (docker build -f services/vault/Dockerfile .).
FROM golang:1.22-alpine AS build
WORKDIR /src
COPY tools/dlops/ ./
RUN CGO_ENABLED=0 go build -trimpath -ldflags "-s -w" -o /dlops .

FROM openbao/openbao:2.2.0
USER root
COPY --from=build /dlops /usr/local/bin/dlops
COPY services/vault/config.hcl /openbao/config/dl-vault.hcl
ENTRYPOINT ["/usr/local/bin/dlops", "vault", "entrypoint"]
