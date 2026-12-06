# DeepSeek Harness Rust - version pins

# This project.
name = deepseek-harness-rust
version = 0.1.0

# Read-only oracle this port tracks (see DECISIONS.md D-002).
upstream = deepseek-harness
upstream_version = 0.2.3-alpha.3
upstream_tag = dsh-v0.2.3-alpha.3
upstream_commit = 841f76d3c51966375ebed9b25512ebce4ac02079

# When upstream publishes a new version, diff that tag against upstream_commit
# to see everything that still needs porting. The same pin is recorded in
# parity/official-packages.json ("oracle").
