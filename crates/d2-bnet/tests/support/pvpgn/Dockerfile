# Local PvPGN for the classic-logon checks (d2r-realm classic).
# pvpgn-server (open-source server, GPL-2.0) is built from its upstream release tag; no
# source is vendored here and no local patch is applied. Release 1.99.8.0.1 (master 2d6ff18d,
# 2026-12-07) has the SRP3, news (w3motd) and SHA-1 block-boundary fixes (see README.md).
FROM ubuntu:24.04
RUN apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        cmake make g++ zlib1g-dev libcurl4-openssl-dev ca-certificates git && rm -rf /var/lib/apt/lists/*
ARG PVPGN_TAG=1.99.8.0.1
ARG PVPGN_COMMIT=2d6ff18d61bf60f716255bd1d075f3be22dee7bf
RUN git clone --branch $PVPGN_TAG --depth 1 https://github.com/pvpgn/pvpgn-server /src \
    && test "$(git -C /src rev-parse HEAD)" = "$PVPGN_COMMIT"
# PvPGN builds src/test only with CMAKE_TESTING_ENABLED; the tests run before the install.
RUN mkdir /build && cd /build \
    && cmake -D WITH_LUA=false -D CMAKE_TESTING_ENABLED=ON -D CMAKE_INSTALL_PREFIX=/usr/local /src \
    && make -j8 && ctest --output-on-failure && make install
COPY start.sh /start.sh
EXPOSE 16112 16113
CMD ["sh", "/start.sh"]
