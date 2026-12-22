# Reproduce M0

Run from this directory. The trials use Linux, Rust 1.100 or later, Python 3.12 or later,
Poppler utilities, Bubblewrap, fontconfig and a local LibreOffice Writer installation.
For Word, make Liberation Sans, Carlito and DejaVu Sans available. The script also checks
Writer's bundled fonts when fontconfig does not find a matching face.

```sh
uv venv
uv pip install -r requirements.txt
. .venv/bin/activate
python check_fixtures.py
cargo run --release --locked
python pdf.py
python bench.py
python word.py --office /usr/lib/libreoffice
```

Pass the absolute Writer installation directory containing `program/soffice` to
`word.py`. It starts a separate disposable Writer session to check profile isolation.
Run the fixture generator only when changing the corpus. Review the rasterized output
before updating the committed references.

```sh
python generate.py /tmp/new-xview-fixtures --office /usr/bin/soffice
```

See [results and decisions](RESULTS.md).
