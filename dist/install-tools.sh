#!/bin/sh
# Builds the command-line tools (cli/, moved from the dawn repo) one
# crate at a time and copies their binaries to ~/7Scripts, which is on PATH.
# With arguments, only those tools are built and installed. The build is
# removed afterwards, like install-apps.sh does. Data the tools look for next
# to their binary (tts-engine/ for tts) is not touched.
#
# The webcam udev rule is installed once by hand:
#   sudo install -m644 cli/webcam/udev/99-webcam-c920.rules /etc/udev/rules.d/
set -eu
cd "$(dirname "$0")/.."
all="cast claude-statusline csv fan-speed md2docx md2pdf md2pdf-beta plaud-get stt tcla tod transcribe tts webcam"
tools="${*:-$all}"
bin="$HOME/7Scripts"
mkdir -p "$bin"
for t in $tools; do
    nice cargo build --release -p "$t"
    install -m755 "target/release/$t" "$bin/$t.new"
    mv -f "$bin/$t.new" "$bin/$t"
done
for t in $tools; do
    cargo clean --release -p "$t"
done
cargo clean --release -p md-core
