# Fuzzing image: the dev image plus a nightly toolchain and cargo-fuzz
# (libFuzzer needs -Zsanitizer=address). Built by `make oxidize-fuzz-image`.
ARG BASE=oxidize-dev
FROM ${BASE}
RUN rustup toolchain install nightly --profile minimal \
    && cargo +nightly install cargo-fuzz --locked \
    && rm -rf /usr/local/cargo/registry /usr/local/cargo/git
