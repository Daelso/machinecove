# The tools that make the Flatpak repository, so that they need not be installed.
FROM debian:trixie-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    appstream appstream-compose ca-certificates dbus flatpak gnupg && rm -rf /var/lib/apt/lists/*
