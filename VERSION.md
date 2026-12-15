# DeepSeek Harness Rust - version pins

# This project.
name = deepseek-harness-rust
version = 0.1.0

# Read-only oracle this port tracks (see DECISIONS.md D-002).
upstream = deepseek-harness
upstream_version = 0.3.0-rc.2
upstream_tag = dsh-v0.3.0-rc.2
upstream_commit = 5cbf6b8d614020bb10f4c1343b0f26c61a40767f

# When upstream publishes a new version, diff that tag against upstream_commit
# to see everything that still needs porting. The same pin is recorded in
# parity/official-packages.json ("oracle").
