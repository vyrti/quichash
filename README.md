# QuicHash

High-performance cryptographic hash utility with SIMD optimization.

The repository is a Cargo workspace containing the reusable `quichash-core`
library and the `quichash` CLI package, which installs the `quichash` executable.

## Features

- **Algorithms**: MD5, SHA-1, SHA-2/3, BLAKE2/3, xxHash3/128
- **Defaults**: BLAKE3 algorithm, parallel processing
- **HDD Mode**: Sequential processing with `--hdd` flag for old mechanical drives
- **SIMD**: Automatic hardware acceleration (SSE, AVX, AVX2, AVX-512, NEON)
- **Optional Fast Mode**: Quick hashing for large files (samples 300MB) ONLY for edge cases
- **Flexible Input**: Files, stdin, or text strings
- **Wildcard Patterns**: Support for `*`, `?`, and `[...]` patterns in file/directory arguments
- **Directory Scanning**: Recursive hashing with parallel processing by default
- **Verification**: Compare hashes against stored database
- **Database Comparison**: Compare two databases to identify changes, moves, and differences
- **Database Analysis**: Analyze database statistics, duplicates, and potential space savings
- **Deduplication**: Find and report duplicate files based on hash comparison
- **.hashignore**: Exclude files using gitignore-style patterns
- **Formats**: QuicHash (`.qh`), hashdeep (`.hashdeep`), two-column checksum verification, JSON reports
- **Compression**: Zstandard compression for QuicHash databases (`.qh.zst`)
- **Cross-Platform**: Linux, macOS, Windows, FreeBSD

## Installation

```bash
cargo install quichash
```

> **Note:** The executable is named `quichash`. Releases up to 0.1.2 installed it
> as `hash`, which is shadowed by the `hash` builtin of POSIX shells (bash, zsh,
> …). Update any scripts or aliases that call `hash`.

Prebuilt Linux binaries from the releases page:

| Asset | Minimum glibc | Oldest tested distro |
|-------|---------------|----------------------|
| `linux-x86_64`, `linux-arm64` | 2.17 | CentOS/RHEL 7 |
| `linux-armv7` | 2.23 | Ubuntu 16.04 (Debian 9 / Raspbian Stretch and later also work) |
| `linux-musl-x86_64`, `linux-musl-arm64` | none (fully static) | any Linux |

Or build from source:

```bash
cargo build --release
```

## Library

Applications should depend on `quichash-core` rather than copying its source.
The default feature set includes all algorithms, folder operations, parallel
processing, memory mapping, and Zstandard manifests. A small BLAKE3-only build can use
`default-features = false, features = ["blake3"]`.

```rust
use quichash_core::{Algorithm, HasherSet};

let mut hashers = HasherSet::new(&[Algorithm::Blake3, Algorithm::Sha256])?;
hashers.update(b"first chunk");
hashers.update(b"second chunk");
let digests = hashers.finalize();
# Ok::<(), quichash_core::HashUtilityError>(())
```

For local trees, `scan_folder` returns a sorted multi-algorithm manifest plus
deterministic folder digests. `verify_folder` verifies every stored digest.
Both accept an `OperationObserver` for application-owned progress and
cooperative cancellation.

See the [complete `quichash-core` guide](crates/quichash-core/README.md) for the
algorithm and feature matrix, byte/stream/file hashing, folder manifests,
formats, verification, progress, cancellation, errors, and compatibility APIs.

## Quick Start

```bash
# Hash a file (uses blake3 by default)
quichash myfile.txt

# Hash text
quichash --text "hello world"

# Hash from stdin
cat myfile.txt | quichash

# Scan directory (parallel by default)
quichash scan -d ./my_dir -b hashes       # creates hashes.qh

# Scan on old HDD (sequential)
quichash scan -d ./my_dir -b hashes --hdd

# Verify
quichash verify -b hashes.qh -d ./my_dir

# Verify a conventional checksum file (algorithm inferred from extension)
quichash verify -b checks.sha256 -d ./my_dir

# Analyze database
quichash analyze -d hashes.qh

# List algorithms
quichash list
```

## Usage

### Hash Files

```bash
quichash myfile.txt                              # Uses blake3 by default
quichash myfile.txt -a sha256                    # Specify algorithm
quichash myfile.txt -a sha256 -a blake3          # Multiple algorithms
quichash largefile.iso -f                        # Fast mode
quichash myfile.txt -b output.txt                # Save to file
quichash myfile.txt --json                       # JSON output
```

### Wildcard Patterns

Hash multiple files using wildcard patterns:

```bash
quichash "*.txt" -a sha256                       # All .txt files
quichash "file?.bin" -a sha256                   # file1.bin, fileA.bin, etc.
quichash "[abc]*.jpg" -a sha256                  # Files starting with a, b, or c
quichash "img202405*.jpg" -a sha256              # All images from May 2024
```

Patterns work with all commands:

```bash
quichash scan -d "data/*/hashes" -a sha256 -b output       # Creates output.qh
quichash verify -b "*.qh" -d "data/*" --json               # Multiple databases/dirs
```

When `scan` matches several directories, it writes one database whose paths
are relative to the directories' closest common parent (`data` above, so rows
read `a/hashes/...`, `b/hashes/...`). Verify that database against that
parent directory: `quichash verify -b output.qh -d data`.

### Hash Text or Stdin
# Custom algorithm
quichash myfile.txt -a sha256

# Write output to file
quichash myfile.txt -b hash.txt

# JSON output
quichash myfile.txt --json
```

### Supported Algorithms

| Algorithm | CLI Name | Output (bits) | Post-Quantum | Notes |
|-----------|----------|---------------|--------------|-------|
| BLAKE3 | `blake3` | 256 | Yes | **Default**, fastest secure hash |
| XXH3-64 | `xxh3` | 64 | No | Maximum throughput, non-cryptographic |
| XXH3-128 | `xxh128` | 128 | No | 128-bit xxHash3, non-cryptographic |
| SHA-256 | `sha256` | 256 | Yes | Standard secure hash |
| SHA-512 | `sha512` | 512 | Yes | High security, fast on 64-bit |
| SHA-224 | `sha224` | 224 | Yes | Truncated SHA-256 |
| SHA-384 | `sha384` | 384 | Yes | Truncated SHA-512 |
| SHA-1 | `sha1` | 160 | No | Legacy compatibility only |
| MD5 | `md5` | 128 | No | Legacy compatibility only |
| SHA3-256 | `sha3-256` | 256 | Yes | Keccak-based standard |
| SHA3-512 | `sha3-512` | 512 | Yes | Keccak-based standard |
| SHA3-224 | `sha3-224` | 224 | Yes | Truncated SHA3-256 |
| SHA3-384 | `sha3-384` | 384 | Yes | Truncated SHA3-512 |
| BLAKE2b | `blake2b` | 512 | Yes | Fast 64-bit cryptographic hash |
| BLAKE2s | `blake2s` | 256 | Yes | Fast 32-bit cryptographic hash |

### Scan Directory

Recursively hashes all files in a directory:

```bash
quichash scan -d /path/to/dir -b hashes                            # Basic; creates hashes.qh
quichash scan -d /path/to/dir -b hashes --hdd                      # Sequential for old HDDs
quichash scan -d /path/to/dir -a sha256 -b hashes                  # Custom algorithm
quichash scan -d /path/to/dir -b hashes -f                         # Fast mode
quichash scan -d /path/to/dir -b hashes -f --hdd                   # Fast mode, sequential
quichash scan -d /path/to/dir -b hashes --compress                 # Creates hashes.qh.zst
quichash scan -d /path/to/dir -b hashes --format hashdeep          # Creates hashes.hashdeep
```

### Verify Directory

```bash
quichash verify -b hashes.qh -d /path/to/dir                      # Parallel (default)
quichash verify -b hashes.qh -d /path/to/dir --hdd                # Sequential for old HDDs
quichash verify -b hashes.qh -d /path/to/dir --json               # JSON output
quichash verify -b checks.md5 -d /path/to/dir                     # GNU/generic checksum rows
quichash verify -b checks.blake3.zst -d /path/to/dir              # Compressed checksum file
```

`verify` exits with status 0 only when every file matches. Changed, missing,
or new files, files that cannot be read, and malformed database lines are
reported and give exit status 1, as do errors such as a missing database, so
scripts can rely on the status. `scan` also exits with status 1 if any file
could not be hashed; it still writes the database, lists the failures on
stderr, and the database is then incomplete.

Databases and reports are written to a temporary file and moved into place
when complete, so an interrupted or failed run never truncates an existing
file. On Unix the directory is synced after the move, so a completed database
also survives a power loss. Writing a report over one of its own inputs is
refused.

Verification accepts strict two-column checksum files in GNU text
(`hash  path`), GNU binary (`hash *path`), or generic whitespace-separated
form. The algorithm is inferred from a case-insensitive extension: `md5`,
SHA-1/2/3 variants, BLAKE2b/s, BLAKE3, XXH3, or XXH128. A final `.zst` or `.zstd` is
ignored for algorithm inference. Blank and `#` comment lines are allowed, but
malformed rows and unknown extensions fail verification. Creating these files
with `scan` is not yet supported.

Recognized extensions are `.md5`; `.sha1`/`.sha-1`; SHA-2 extensions from
`.sha224` through `.sha512` with optional hyphens; `.sha3-224` through
`.sha3-512`; `.blake2b`/`.blake2b-512`; `.blake2s`/`.blake2s-256`;
`.blake3`; `.xxh3`; and `.xxh128`.

## Performance Optimizations

### Parallel Verification (Default)

The verification engine uses parallel processing by default for significantly faster verification:

```bash
# Parallel verification (default, 2-4x faster)
quichash verify -b hashes.qh -d /path/to/dir

# Sequential verification (for old HDDs)
quichash verify -b hashes.qh -d /path/to/dir --hdd
```

**Performance improvements:**
- **Parallel by default**: Uses all CPU cores via rayon (like scan)
- **Path canonicalization caching**: Reduces redundant filesystem calls
- **Optimized file collection**: Efficient recursive directory traversal
- **Reduced overhead**: Minimizes lock contention in parallel mode

**Parallel mode (default):**
- SSDs or NVMe drives (no seek penalty)
- Large numbers of files (>1000)
- Fast network storage
- Modern systems with multiple cores

**Sequential mode (--hdd flag):**
- Old mechanical HDDs (avoid thrashing)
- Network drives with high latency
- Systems with limited CPU cores
- When minimizing system load

```bash
quichash verify -b hashes.qh -d /path/to/dir              # Verify
quichash verify -b hashes.qh.zst -d /path/to/dir          # Compressed
quichash verify -b hashes.qh -d /path/to/dir --json       # JSON
```

Output shows: Matches, Mismatches, Missing files, New files

### Compare Databases

Compare two hash databases to identify changes, moves, and differences:

```bash
quichash compare db1.qh db2.qh                            # Compare two databases
quichash compare db1.qh db2.qh -b report.txt              # Save report to file
quichash compare db1.qh db2.qh --format json              # JSON output
quichash compare db1.qh db2.qh --format hashdeep          # Hashdeep audit format
quichash compare db1.qh.zst db2.qh.zst                    # Compare compressed databases
quichash compare db1.qh db2.qh.zst                        # Mix compressed and plain
```

Output shows:
- **Unchanged**: Files with same hash in both databases
- **Changed**: Files with different hashes
- **Moved**: Files renamed or moved (same hash, different path)
- **Removed**: Files in DB1 but not DB2
- **Added**: Files in DB2 but not DB1

### Analyze Database

Analyze a hash database to view statistics, duplicates, and potential space savings:

```bash
quichash analyze -d hashes.qh                             # Analyze database
quichash analyze -d hashes.qh --json                      # JSON output
quichash analyze -d hashes.qh -b report.txt               # Save report to file
quichash analyze -d hashes.qh.zst                         # Analyze compressed database
```

Output shows:
- **Database info**: Path, format (quichash/hashdeep), size
- **Summary**: Total files, unique hashes, algorithms used
- **File sizes**: Total size of all files (hashdeep format only)
- **Duplicates**: Number of duplicate groups, duplicate files, potential space savings

### Deduplicate Files

Find and report duplicate files based on hash comparison:

```bash
quichash dedup -d /path/to/dir                # Find duplicates (dry-run)
quichash dedup -d /path/to/dir -b report.txt  # Save report to file
quichash dedup -d /path/to/dir -f             # Fast mode
quichash dedup -d /path/to/dir --json         # JSON output
```

Output shows duplicate groups with file paths and sizes.

### Benchmark & List

```bash
quichash benchmark                    # Benchmark all algorithms
quichash benchmark -s 500             # Custom data size
quichash list                         # List algorithms
quichash list --json                  # JSON output
```

## Command-Line Options

| Command | Option | Description |
|---------|--------|-------------|
| | `FILE` | File or wildcard pattern to hash (omit for stdin) |
| | `-t, --text <TEXT>` | Hash text string |
| | `-a, --algorithm <ALG>` | Algorithm (default: blake3) |
| | `-b, --output <FILE>` | Write to file |
| | `-f, --fast` | Fast mode (samples 300MB) |
| | `--json` | JSON output |
| scan | `-d, --directory <DIR>` | Directory or wildcard pattern to scan |
| | `-a, --algorithm <ALG>` | Algorithm (default: blake3) |
| | `-b, --database <FILE>` | Output database |
| | `--hdd` | Sequential mode for old HDDs (default: parallel) |
| | `-f, --fast` | Fast mode |
| | `--format <FMT>` | quichash (default) or hashdeep |
| | `--compress` | Zstandard compression; QuicHash only |
| | `--json` | JSON output |
| verify | `-b, --database <FILE>` | Database file or wildcard pattern |
| | `-d, --directory <DIR>` | Directory or wildcard pattern to verify |
| | `--json` | JSON output |
| compare | `DATABASE1` | First database file (supports .zst) |
| | `DATABASE2` | Second database file (supports .zst) |
| | `-b, --output <FILE>` | Write report to file |
| | `--format <FMT>` | plain-text, json, or hashdeep |
| analyze | `-d, --database <FILE>` | Database file to analyze (supports .zst) |
| | `-b, --output <FILE>` | Write report to file |
| | `--json` | JSON output |
| dedup | `-d, --directory <DIR>` | Directory to scan for duplicates |
| | `-f, --fast` | Fast mode |
| | `-b, --output <FILE>` | Write report to file |
| | `--json` | JSON output |
| benchmark | `-s, --size <MB>` | Data size (default: 100) |
| | `--json` | JSON output |

## .hashignore

Exclude files using gitignore-style patterns.

The pattern syntax is largely compatible with `.gitignore`, but `.hashignore`
is not a full reimplementation of Git's ignore behavior.

- QuicHash only reads `.hashignore`, not `.gitignore`, `.git/info/exclude`, or
  Git's global excludes.
- `scan` and `dedup` use `.hashignore`. `verify` currently does not.

For directory-scanning commands such as `scan` and `dedup`, QuicHash looks for
`.hashignore` in the directory you pass with `-d/--directory` and then in that
directory's parent directories. It does not use the current working directory
unless that is the scanned directory, it does not use the directory containing
the `quichash` binary, and it does not look for additional `.hashignore` files in
subdirectories while walking the tree.

Example: if you scan `/path/to/dir`, QuicHash reads `/path/to/dir/.hashignore`
if present, then continues checking `/path/to/.hashignore`, `/path/.hashignore`,
and so on up the directory tree.

As in Git, patterns containing a slash are relative to the directory holding
that `.hashignore`, and a file closer to the scanned directory takes
precedence over one further up (so `!keep.log` in `/path/to/dir/.hashignore`
overrides `*.log` in `/path/.hashignore`). An unreadable `.hashignore` or an
invalid pattern stops the scan with an error instead of silently hashing files
that should have been excluded.

```bash
cat > /path/to/dir/.hashignore << 'EOF'
*.log
*.tmp
build/
node_modules/
!important.log
EOF

quichash scan -d /path/to/dir -a sha256 -b hashes
```

Patterns: `*.ext`, `dir/`, `!pattern`, `#comments`, `**/*.ext`

## Output Formats

**QuicHash** (default, `.qh`):
```
<hash>  <algorithm>  <mode>  <filepath>
```

File paths that are not valid UTF-8 or contain a line break are stored
losslessly, GNU coreutils style: the row starts with `\` and the path uses
the escapes `\\`, `\n`, `\r` and `\xHH` (one raw byte). All other rows are
unchanged.

```
\d33fb48a...  blake3  normal  name_\xe9.txt
```

**Hashdeep**: CSV format with file size, compatible with hashdeep tool.
Like hashdeep, file names are written as their raw bytes. A name containing a
line break cannot be represented in this format; `scan` skips such a file and
reports it (use the QuicHash format to record it).

**JSON**: Structured output for automation. Paths that are not valid UTF-8
are written with `\xHH` escapes for the invalid bytes.

**XXH3 digests** use xxHash's canonical big-endian byte order, matching
`xxhsum` and other xxHash tools. Databases containing `xxh3` or `xxh128`
digests created by QuicHash 0.2.1 or earlier stored the bytes reversed; scan
those directories again to replace them.

**Two-column checksums**: verification-only input such as `.md5`, `.sha256`,
or `.blake3`; both GNU markers and generic whitespace separators are accepted.
File names are read as bytes, and the GNU escapes `\\`, `\n`, and `\r` are
decoded. The single-algorithm output of `quichash FILE` escapes file names
the same way, so a name containing a line break cannot split a line.

New scan paths are normalized by format: `-b hashes`, `hashes.txt`, or
`hashes.db` create `hashes.qh`; `--compress` creates `hashes.qh.zst`; and
`--format hashdeep` creates `hashes.hashdeep`. Hashdeep compression is not
supported for new scans. Legacy `.txt`, `.db`, `.hashdeep`, and `.zst` files
remain readable because input format detection is content-based.

## Performance

| Algorithm | Throughput | Use Case |
|-----------|-----------|----------|
| xxHash3 | 10-30 GB/s | Non-crypto, max speed |
| BLAKE3 | 1-3 GB/s | Crypto, fastest |
| SHA-512 | 600-900 MB/s | Crypto, 64-bit |
| SHA-256 | 500-800 MB/s | Crypto, common |
| SHA3-256 | 200-400 MB/s | Post-quantum |

**Tips:**
- Parallel processing is enabled by default (2-4x faster on multi-core)
- Use `--hdd` for old mechanical drives (sequential processing)
- Use `-f` for large files (10-100x faster)
- BLAKE3 is the default algorithm (fastest cryptographic hash)
- Compile with `RUSTFLAGS="-C target-cpu=native"` for best performance

**Fast Mode Speedup:**
- 1 GB: ~7x faster
- 10 GB: ~67x faster
- 100 GB: ~667x faster

## Fast Mode

Samples 300MB (first/middle/last 100MB) instead of entire file.

**Good for:** Quick checks, large files, backups
**Not for:** Full verification, forensics, small files

## Common Use Cases

```bash
# Verify downloaded file
quichash downloaded-file.iso -a sha256

# Backup verification (parallel by default)
quichash scan -d /data -b backup
quichash verify -b backup.qh -d /data

# Backup on old HDD (sequential processing)
quichash scan -d /data -b backup --hdd
quichash verify -b backup.qh -d /data

# Monitor changes
quichash scan -d /etc/config -b baseline
quichash verify -b baseline.qh -d /etc/config

# Compare two snapshots
quichash scan -d /data -b snapshot1
# ... time passes ...
quichash scan -d /data -b snapshot2
quichash compare snapshot1.qh snapshot2.qh -b changes.txt

# Analyze database for duplicates and stats
quichash analyze -d media.qh                          # View stats and duplicates
quichash analyze -d media.qh --json                   # JSON output for automation

# Find duplicates in directory
quichash dedup -d /media                              # Quick duplicate scan

# Forensic analysis
quichash scan -d /evidence -a sha3-256 -b evidence
quichash scan -d /evidence -a sha256 -b evidence --format hashdeep

# Quick checksums (blake3 is default)
quichash large-backup.tar.gz -f
quichash scan -d /backups -b checksums -f

# Automation
quichash verify -b hashes.qh -d /data --json | jq '.report.mismatches'
quichash compare db1.qh db2.qh --format json | jq '.summary'
```

## Algorithm Selection

**Recommended:**
- SHA-256: Widely supported, good security
- BLAKE3: Fastest cryptographic hash
- SHA3-256: Post-quantum resistant

**Deprecated:**
- MD5, SHA-1: Use only for compatibility

**Non-crypto (trusted environments):**
- xxHash3/128: Maximum speed

## SIMD Optimization

Automatic support for SSE, AVX, AVX2, AVX-512 (x86_64) and NEON (ARM).

Verify: `cargo test --release --test simd_verification -- --nocapture`

## Wildcard Patterns

Supported patterns:
- `*` - Matches any number of characters (e.g., `*.txt`, `file*`)
- `?` - Matches exactly one character (e.g., `file?.bin`)
- `[...]` - Matches any character in brackets (e.g., `[abc]*.jpg`)

**Examples:**
```bash
quichash "*.txt" -a sha256                       # All .txt files in current dir
quichash "data/*.bin" -a sha256                  # All .bin files in data/
quichash "file?.txt" -a sha256                   # file1.txt, fileA.txt, etc.
quichash "[abc]*.jpg" -a sha256                  # Files starting with a, b, or c
quichash scan -d "backup/*/data" -a sha256 -b hashes  # Multiple directories
quichash verify -b "*.qh" -d "data/*"             # All .qh files against all data dirs
```

**Notes:**
- Patterns are expanded by the shell or the application
- If no files match, an error is displayed
- Multiple matches are processed in sorted order
- For scan with multiple directories, one database is written with paths
  relative to the directories' common parent
- For verify with multiple databases or directories, every pair is verified
  and the results are aggregated

## Troubleshooting

| Issue | Solution |
|-------|----------|
| Unsupported algorithm | Run `quichash list` to see available algorithms |
| Permission errors | Use `sudo quichash scan -d /protected/dir ...` |
| Slow performance | Use `-p` for parallel, `-f` for fast mode, or BLAKE3 |
| Fast mode not working | Fast mode only works with files (not stdin/text) |
| .hashignore not working | `scan` and `dedup` use `.hashignore`; put it in the scanned directory or one of its parent directories. Subdirectories are not searched for extra ignore files |
| Wildcard pattern not matching | Ensure pattern is quoted (e.g., `"*.txt"` not `*.txt`) |
| No files match pattern | Check pattern syntax and file locations |

## Contributing

We welcome contributions to QuicHash! To contribute, you must certify that you have the right to submit your contribution and agree to license it under the project's dual MIT/Apache-2.0 license.

#### Inbound = Outbound License

All contributions to QuicHash are made under the same dual MIT/Apache-2.0 license as the project itself.

## License

QuicHash is licensed under either:

- **MIT License** ([LICENSE-MIT](LICENSE-MIT))

or

- **Apache License, Version 2.0** ([LICENSE-APACHE](LICENSE-APACHE))

at your option.
