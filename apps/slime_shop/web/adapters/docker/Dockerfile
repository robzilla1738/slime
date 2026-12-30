# Required runtime env: -e SLIME_WEB_SECRET=<64-hex non-zero secret>
# shop_web_server binds loopback (127.0.0.1:8080); run TLS proxy (e.g. Caddyfile) as a sidecar.
FROM debian:bookworm-slim
RUN useradd -m -u 10001 slime
WORKDIR /app
COPY shop_web_server /app/shop_web_server
USER 10001
ENV SLIME_GRANT_NET=loopback
ENV SLIME_GRANT_DB=/data/shop.db
ENV SLIME_GRANT_FS_ROOT=/data
EXPOSE 8080
HEALTHCHECK --interval=10s --timeout=2s CMD ["/bin/sh", "-c", "exec 3<>/dev/tcp/127.0.0.1/8080"]
ENTRYPOINT ["/app/shop_web_server", "--db", "/data/shop.db", "--port", "8080", "--secure-cookies"]
