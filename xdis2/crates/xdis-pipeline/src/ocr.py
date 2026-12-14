"""Run Tesseract directly through pgsrip, excluding transparent PGS palette entries."""
import os
import runpy
import sys
from babelfish import Language
from pgsrip.formats import pgs

def ink(entry):
    return 0 if entry.alpha >= 96 and entry.y >= 128 else 255

pgs.pixel_color = ink
os.environ.setdefault('OMP_THREAD_LIMIT', '1')
show_language = sys.argv[1] == '--language'
lang = sys.argv[2] if show_language else sys.argv[1]
if len(lang) == 3:
    try:
        code = Language.fromalpha3b(lang)
    except Exception:
        code = Language(lang)
    lang = str(code)
if show_language:
    print(lang)
    sys.exit(0)
sys.argv[1:] = ['rip', '--force', '--engine', 'tesseract', '--no-tesseract-download',
                '--no-post-processor', '--workers', '3', '-l', lang, *sys.argv[2:]]
runpy.run_module('pgsrip', run_name='__main__')
