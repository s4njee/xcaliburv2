"""Reads a PGS subtitle track into SubRip text, beside it.

    ocr.py --language LANG     the code the track will be read as
    ocr.py --check LANG...     which readers there are for these languages, as JSON
    ocr.py LANG TRACK.sup      writes TRACK.srt, and TRACK.json with the lines that are doubtful

Each subtitle is drawn on its own and split into lines. A neural recogniser (PP-OCR) reads the
lines and Tesseract reads the same picture; where they differ, `settle` picks. Without the
recogniser or a model for the script, Tesseract's reading stands alone, with the same corrections.
"""
import base64
import difflib
import io
import json
import os
import re
import struct
import subprocess
import sys
import unicodedata
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

# The recogniser is kept apart from the encoding runtime (scripts/install-ocr.sh).
HOME = Path(os.environ.get('XDIS_OCR_HOME') or Path.home() / '.local/share/xdis-ocr')
# ISO 639-2 has two codes for some languages; Tesseract names its models by the second.
TERMINOLOGY = dict(alb='sqi', arm='hye', baq='eus', bur='mya', chi='chi_sim', cze='ces', dut='nld',
                   fre='fra', geo='kat', ger='deu', gre='ell', ice='isl', mac='mkd', may='msa',
                   per='fas', rum='ron', slo='slk', tib='bod', wel='cym')
LATIN = set('''afr sqi eus bos cat hrv ces dan nld est fil fin fra glg deu hun isl ind gle ita lat lav
    lit msa mlt nor nob nno pol por ron slk slv spa swa swe tgl tur vie cym'''.split())


# --- The pictures -------------------------------------------------------------------------------

def unpack(data, width, height):
    """PGS run lengths to palette indexes."""
    import numpy as np
    out = np.zeros(width * height, np.uint8)
    i = at = 0
    while i < len(data) and at < len(out):
        color, run = data[i], 1
        i += 1
        if not color:
            flags = data[i]
            i += 1
            if not flags:
                at = -(-at // width) * width
                continue
            run = flags & 0x3f
            if flags & 0x40:
                run = run << 8 | data[i]
                i += 1
            if flags & 0x80:
                color = data[i]
                i += 1
        out[at:at + run] = color
        at += run
    return out.reshape(height, width)


def segments(data):
    at = 0
    while at + 13 <= len(data):
        if data[at:at + 2] != b'PG':
            raise ValueError(f'not a PGS segment at byte {at}')
        pts, _, kind, size = struct.unpack('>IIBH', data[at + 2:at + 13])
        yield pts / 90, kind, data[at + 13:at + 13 + size]
        at += 13 + size


def draw(placed, objects, palette):
    """One subtitle as dark text on white. Outlines and shadows are dark, so they vanish."""
    import numpy as np
    light = (palette[:, 0].astype(np.uint16) * palette[:, 1] // 255).astype(np.uint8)
    parts = []
    for number, x, y, crop in placed:
        if number not in objects:
            continue
        (width, height), data = objects[number]
        part = light[unpack(bytes(data), width, height)]
        if crop:
            left, top, w, h = crop
            part = part[top:top + h, left:left + w]
        parts.append((x, y, part))
    if not parts:
        return None
    left, top = min(p[0] for p in parts), min(p[1] for p in parts)
    right = max(x + p.shape[1] for x, _, p in parts)
    bottom = max(y + p.shape[0] for _, y, p in parts)
    page = np.zeros((bottom - top, right - left), np.uint8)
    for x, y, part in parts:
        spot = page[y - top:y - top + part.shape[0], x - left:x - left + part.shape[1]]
        np.maximum(spot, part, out=spot)
    peak = int(page.max())
    if peak < 48:
        return None  # faded out
    return 255 - (page.astype(np.uint16) * 255 // peak).astype(np.uint8)


def pictures(path):
    """(start, end, picture) of every subtitle, in milliseconds."""
    import numpy as np
    objects, palettes, found, shown, state = {}, {}, [], None, None
    last = 0
    for time, kind, body in segments(Path(path).read_bytes()):
        last = time
        if kind == 0x16:
            if body[7] & 0xc0:  # a new epoch or an acquisition point
                objects, palettes = {}, {}
            placed, at = [], 11
            for _ in range(body[10]):
                number, _, flags, x, y = struct.unpack('>HBBHH', body[at:at + 8])
                at += 8
                crop = None
                if flags & 0x80:
                    crop = struct.unpack('>HHHH', body[at:at + 8])
                    at += 8
                placed.append((number, x, y, crop))
            state = (time, body[9], placed)
        elif kind == 0x14:
            entries = np.frombuffer(body[2:], np.uint8).reshape(-1, 5)
            palette = palettes.setdefault(body[0], np.zeros((256, 2), np.uint8))
            palette[entries[:, 0]] = entries[:, [1, 4]]
        elif kind == 0x15:
            number = struct.unpack('>H', body[:2])[0]
            if body[3] & 0x80:
                objects[number] = (struct.unpack('>HH', body[7:11]), bytearray(body[11:]))
            elif number in objects:
                objects[number][1].extend(body[4:])
        elif kind == 0x80 and state:
            time, palette, placed = state
            page = draw(placed, objects, palettes[palette]) if placed and palette in palettes else None
            same = (shown is not None and page is not None and shown[1].shape == page.shape
                    and np.abs(shown[1].astype(int) - page).mean() < 4)
            if same:  # a fade or a repeat of what is already on screen
                continue
            if shown is not None:
                found.append((shown[0], time, shown[1]))
            shown = None if page is None else (time, page)
            state = None
    if shown is not None:
        found.append((shown[0], max(last, shown[0] + 1000), shown[1]))
    return found


def lines(page):
    """The rows of text, top to bottom. Accents and dots stay with their letters."""
    rows = (page < 128).any(1)
    bands, start = [], None
    for y, ink in enumerate([*rows, False]):
        if ink and start is None:
            start = y
        elif not ink and start is not None:
            bands.append([start, y])
            start = None
    if not bands:
        return []
    # A row of dots or accents belongs to the nearer line: its own letters are just below it.
    small = max(bottom - top for top, bottom in bands) * 0.4
    joined = [band for band in bands if band[1] - band[0] >= small]
    for top, bottom in bands:
        if bottom - top < small:
            near = min(joined, key=lambda line: max(line[0] - bottom, top - line[1]))
            if max(near[0] - bottom, top - near[1]) < small:
                near[:] = min(near[0], top), max(near[1], bottom)
            else:
                joined.append([top, bottom])  # a line of dots or dashes alone
    joined.sort()
    return [page[max(0, top - 4):bottom + 4] for top, bottom in joined]


# --- The two readers ----------------------------------------------------------------------------

def neural_model(language):
    """The file of its model, or None when there is none for its script."""
    if language in LATIN | {'eng', 'ara'}:
        return HOME / {'eng': 'en.onnx', 'ara': 'arabic.onnx'}.get(language, 'latin.onnx')


class Neural:
    """PP-OCR's line recogniser: a picture 48 rows high to a score per character and column."""

    def __init__(self, language):
        model = neural_model(language)
        if not model:
            raise LookupError(f'no neural model for {language}')
        sys.path.append(str(HOME / 'site-packages'))
        import onnxruntime
        options = onnxruntime.SessionOptions()
        options.intra_op_num_threads = 4
        options.log_severity_level = 3
        self.session = onnxruntime.InferenceSession(
            str(model), options, providers=['CPUExecutionProvider'])
        known = self.session.get_modelmeta().custom_metadata_map['character'].splitlines()
        self.characters = ['', *known, ' ']

    def line(self, strip):
        import numpy as np
        import cv2
        inked = np.flatnonzero((strip < 250).any(0))
        if not len(inked):
            return ''
        strip = np.pad(strip[:, inked[0]:inked[-1] + 1], ((2, 2), (12, 12)), constant_values=255)
        height, width = strip.shape
        width = max(16, round(width * 48 / height))
        scaled = cv2.resize(strip, (width, 48), interpolation=cv2.INTER_LINEAR)
        batch = np.repeat(scaled[None, None].astype(np.float32) / 127.5 - 1, 3, axis=1)
        scores = self.session.run(None, {'x': batch})[0][0]
        best = scores.argmax(1)
        kept = [i for i, c in enumerate(best) if c and (i == 0 or best[i - 1] != c)]
        if not kept or scores[kept, best[kept]].mean() < 0.7:
            return ''
        return ''.join(self.characters[best[i]] for i in kept).strip()


def tesseract(page, language, mode='6', scale=1):
    from PIL import Image, ImageOps
    png, picture = io.BytesIO(), Image.fromarray(page)
    if scale != 1:
        picture = picture.resize([max(1, round(side * scale)) for side in picture.size], Image.LANCZOS)
    ImageOps.expand(picture, 20, 255).save(png, 'PNG')
    done = subprocess.run(['tesseract', '-', '-', '-l', language, '--psm', mode],
                          input=png.getvalue(), stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          env={'OMP_THREAD_LIMIT': '1', **os.environ})
    if done.returncode:
        raise RuntimeError(done.stderr.decode(errors='replace').strip() or 'tesseract failed')
    return [line.strip() for line in done.stdout.decode().splitlines() if line.strip()]


# --- Choosing and correcting --------------------------------------------------------------------

def straight(text):
    for curly, plain in (('‘', "'"), ('’', "'"), ('“', '"'), ('”', '"'), ("''", '"'), ('…', '...')):
        text = text.replace(curly, plain)
    text = re.sub(r'''(?<=\w)"'(?=\s|$)''', '"', text)
    return re.sub(r'\s+', ' ', text).strip()


def letters_i(text, language):
    """Capital I, small l and the bar are one stroke in most subtitle fonts."""
    text = re.sub(r'\|(?=I\b)|(?<=\bI)\|', '', text).replace('|', 'I')

    def word(match):
        w = match[0]
        stem = w[:-1] if w.endswith('s') else w
        capitals = sum(c.isupper() and c != 'I' for c in stem)
        # An abbreviation ("SlBO", "MRls", "Ml"), but not "All" or "El".
        if all(c.isupper() or c == 'l' for c in stem) and (
                capitals > 1 or re.fullmatch('[B-DF-HJ-NP-TV-Z]l+', w)):
            return stem.replace('l', 'I') + w[len(stem):]
        # Inside a word, after a small letter: "HadIey". Names such as "McIntyre" keep theirs.
        return re.sub(r'(?<=[a-z])I(?=[a-z])(?<!Mc.)', 'l', w) if not w.startswith('Mc') else w

    text = re.sub(r"[^\W\d_]{2,}", word, text)
    if language == 'eng':
        text = re.sub(r"(?<=\w)'[Il]{1,3}\b", "'ll", text)
        text = re.sub(r"(?<![\w'])l(?=$|[^\w'])|(?<![\w'])l(?='(?:m|d|ll|ve)\b)", 'I', text)
    return text


def odd(word):
    """Capitals where no word has them: "HouSe", "NcV"."""
    core = re.sub(r'[^\w]', '', word)
    return bool(re.search(r'[a-z][A-Z][a-z]', core) and not re.match(r'Ma?c|De|La|Le|Di|Van|O', core)
                or re.fullmatch(r'[A-Z][a-z][A-Z]+|[A-Z]{2,}[a-rt-z]', core))


# The Latin model mistakes these languages' own letters ("pà" for "på", "missã" for "missä"), runs
# doubled ones together ("tietä") and drops the Turkish "ş" beside an "ı". Tesseract's models are for
# one language and get them right. In Spanish and French it is the other way around ("Sí", "Ça").
# Polish, Czech, Hungarian, Romanian and the rest have not been compared.
OWN_LETTERS = {'dan', 'fin', 'nor', 'swe', 'tur'}


def plain(word):
    word = word.replace('ı', 'i').replace('¡', 'i').replace('ø', 'o').replace('Ø', 'O').replace('İ', 'I')
    word = word.replace('æ', 'ae').replace('Æ', 'AE')
    return ''.join(c for c in unicodedata.normalize('NFD', word) if not unicodedata.combining(c))


def own_letters(ours, theirs, language):
    """The word with Tesseract's letters, when the two differ only as OWN_LETTERS explains."""
    a, b = (re.fullmatch(r'([^\w¡]*)([\w¡]+(?:[-\'][\w¡]+)*)(\W*)', w) for w in (ours, theirs))
    if not a or not b or any(c.isdigit() for c in a[2] + b[2]):
        return ours
    one, two = plain(a[2]), plain(b[2])
    core = b[2]
    if language == 'tur' and one[1:] and one[0].islower() and two[0] == 'I':
        if a[1].endswith('...') and '¡' not in a[2]:  # a sentence that goes on
            core = 'i' + core[1:]
        two = 'i' + two[1:]
    if language == 'tur' and re.search(r"'[İI][a-zçğıöşü]", a[2]):  # "Mike'In"
        one = two if one.lower() == two.lower() else one
    once = lambda w: re.sub(r'(.)\1', r'\1', w)
    same = one.replace('aee', 'ae') == two.replace('aee', 'ae') or once(one) == once(two) and len(two) > len(one)
    if language == 'tur' and not same and 0 < len(two) - len(one) < 4:
        left = iter(two.lower())  # only "ş" is missing
        lost = list(core.lower().replace('i̇', 'i'))
        same = all(c in left for c in one.lower()) and 'ş' in lost and (
            len(two) - len(one) <= lost.count('ş') + (len(once(two)) < len(two)))
    return a[1] + core + a[3] if same else ours


def settle(neural, other, language=''):
    """The neural reading, except where Tesseract is the better witness: quotes, spaces after
    dots, the number of dots, and impossible capitals."""
    a, b = neural.split(' '), other.split(' ')
    out = []
    for kind, i, j, k, m in difflib.SequenceMatcher(None, a, b, False).get_opcodes():
        ours, theirs = ' '.join(a[i:j]), ' '.join(b[k:m])
        if kind == 'replace' and language in OWN_LETTERS and j - i == m - k:
            ours = ' '.join(own_letters(x, y, language) for x, y in zip(a[i:j], b[k:m]))
        bare = [re.sub(r'''['"]''', '', s) for s in (ours, theirs)]
        if kind == 'equal' or not ours or not theirs:
            pass
        elif bare[0] == bare[1]:
            # Each loses a mark now and then: `"'cause`, `"Design."`.
            ours = max(ours, theirs, key=len)
        elif re.sub(r'\.+', '.', ours) == re.sub(r'\.+', '.', theirs):
            ours = theirs if '...' in theirs else ours
        elif ours.replace(' ', '') == theirs.replace(' ', '') and re.search(r'[.?!]["\']? \S', theirs):
            ours = theirs
        elif ours.lower() == theirs.lower() and (
                odd(ours) and not odd(theirs)
                or i and ours[0].isupper() and theirs.islower() and out[-1][-1:] not in '.?!:"'):
            ours = theirs  # "So We need"
        elif i + 1 == j and k + 1 == m and re.sub('[Il1|]', 'l', ours) == re.sub('[Il1|]', 'l', theirs):
            # Only the stroke differs. A word that starts "Io" or "Ie" is nearly always "lo", "le".
            if re.match(r'\W*I[a-z]', ours) and re.match(r'\W*l[a-z]', theirs):
                ours = theirs
        if ours:
            out.append(ours)
    return ' '.join(out)


# --- Arabic -------------------------------------------------------------------------------------

def forward(text):
    """The recogniser reads from the left; Arabic runs from the right, but its numbers do not."""
    text = re.sub(r"[A-Za-z0-9٠-٩](?:[A-Za-z0-9٠-٩.,:/%'-]*[A-Za-z0-9٠-٩])?", lambda m: m[0][::-1], text[::-1])
    return text.translate(str.maketrans('()[]«»', ')(][»«'))


def tidy_arabic(text):
    text = re.sub('[\u200e\u200f\u202a-\u202e|]', '', text)
    text = re.sub(r'^(\W*)ـ', r'\1-', text)
    text = re.sub('(?<=\\w)[أإآا]+\u064b[ا]?|(?<=\\w)[أا]{2}\\b', 'ا\u064b', text)
    text = re.sub(r'\.{2,}', '...', text)
    text = re.sub(r'^- *', '- ', text)
    text = re.sub(r' +([،؟.!؛])', r'\1', text)
    return re.sub(r'\s+', ' ', text).strip()


def settle_arabic(neural, other):
    """The neural letters, with the full stops and spaces that only Tesseract keeps. It misses whole
    lines, and reads a comma as a hamza."""
    bare = lambda text: ''.join(c for c in text if c.isalpha())
    ours, theirs = tidy_arabic(neural), tidy_arabic(other)
    if not bare(ours) or not bare(theirs):
        return ours or theirs
    if difflib.SequenceMatcher(None, bare(ours), bare(theirs), False).ratio() < 0.75:
        return ours
    marks = lambda text: ''.join(c for c in text if c in ' .?!؟-')
    out = []
    for kind, i, j, k, m in difflib.SequenceMatcher(None, ours, theirs, False).get_opcodes():
        a, b = ours[i:j], theirs[k:m]
        if kind == 'insert':
            out.append('\u064b' if b == '\u064b' else '' if bare(b) else marks(b))
        elif kind == 'replace' and a in 'أا' and re.fullmatch('[أا]?\u064b\\W*', b):
            out.append('ا\u064b' + marks(b))  # "شكرأ"
        elif kind == 'replace' and not bare(a) and not bare(b) and '،' not in a:
            out.append(marks(b) or a)
        else:
            out.append(a)
    return tidy_arabic(''.join(out))


def read_arabic(strips, neural):
    """The text, and Tesseract's."""
    made, seen = [], []
    for strip in strips:
        tries = (' '.join(tesseract(strip, 'ara', '7', scale)) for scale in (0.5, 1))
        seen.append(next((t for t in tries if t), ''))
        made.append(settle_arabic(forward(neural.line(strip)), seen[-1]))
    return tuple('\n'.join(line for line in lines if line) for lines in (made, seen))


def read(page, neural, language):
    """The text, and what Tesseract alone saw; nothing when it is the only reader."""
    strips = lines(page)
    if not strips:
        return '', ''
    if language == 'ara' and neural:
        return read_arabic(strips, neural)
    clean = lambda text: letters_i(straight(text), language)
    other = [clean(line) for line in tesseract(page, language)]
    if neural is None:
        return '\n'.join(other), ''
    ours = [clean(neural.line(strip)) for strip in strips]
    if len(ours) == len(other):
        ours = [letters_i(settle(a, b, language), language) if a else b for a, b in zip(ours, other)]
    ours = [line for line in ours if line]
    text = '\n'.join(re.sub(r'(?<!\.)\.\.$', '...', line) for line in ours)
    return text or '\n'.join(other), '\n'.join(other)


# --- The doubtful lines -------------------------------------------------------------------------

# The dictionaries that Hunspell has for the languages of discs. Aspell takes the first two letters.
DICTIONARIES = dict(eng='en_US', fra='fr_FR', deu='de_DE', spa='es_ES', ita='it_IT', por='pt_PT',
                    nld='nl_NL', swe='sv_SE', dan='da_DK', nor='nb_NO', fin='fi_FI', pol='pl_PL',
                    ces='cs_CZ', slk='sk_SK', hun='hu_HU', ron='ro_RO', tur='tr_TR', rus='ru_RU',
                    ukr='uk_UA', ell='el_GR', hrv='hr_HR', slv='sl_SI', est='et_EE', lav='lv_LV',
                    lit='lt_LT', cat='ca_ES', isl='is_IS', ara='ar')


def differ(text, other):
    """Whether two readings are of other letters. Marks and capitals are often settled well."""
    a, b = (re.sub(r'[\W_]', '', t).casefold() for t in (text, other))
    if re.search('[\u0600-\u06ff]', a):  # Tesseract leaves out much Arabic
        return bool(b) and difflib.SequenceMatcher(None, a, b, False).ratio() < 0.75
    return a != b


def unknown_words(texts, language):
    """The words that no dictionary has, and the dictionary's name. A word that comes three times is
    a name or a word of the story."""
    seen = {}
    for text in texts:
        for word in re.findall(r"[^\W\d_]+(?:'[^\W\d_]+)*", text):
            seen[word] = seen.get(word, 0) + 1
    name = DICTIONARIES.get(language)
    for command in (['hunspell', '-i', 'utf-8', '-d', name, '-l'],
                    ['aspell', 'list', '--encoding=utf-8', f'--lang={(name or "")[:2]}']):
        if not name or not seen:
            break
        try:
            done = subprocess.run(command, input='\n'.join(seen), capture_output=True, encoding='utf-8')
        except OSError:
            continue
        if done.returncode == 0:
            return {w for w in done.stdout.split() if seen.get(w, 0) < 3}, f'{command[0]} {name}'
    return set(), None


def picture(page):
    from PIL import Image
    png = io.BytesIO()
    Image.fromarray(page).save(png, 'PNG', optimize=True)
    return base64.b64encode(png.getvalue()).decode()


def doubts(cues, texts, language, readers):
    """Every line, with what makes it doubtful, for `xdis2 job doubts`."""
    unknown, dictionary = unknown_words([text for text, _ in texts], language)
    found = []
    for (start, end, page), (text, other) in zip(cues, texts):
        cue = dict(start=round(start), end=round(end), text=text)
        if readers > 1 and differ(text, other):
            cue['other'] = other
        words = [w for w in re.findall(r"[^\W\d_]+(?:'[^\W\d_]+)*", text) if w in unknown]
        if words:
            cue['words'] = list(dict.fromkeys(words))
        if len(cue) > 3 or not text:
            cue['picture'] = picture(page)
        found.append(cue)
    return dict(language=language, readers=readers, dictionary=dictionary, cues=found)


def stamp(milliseconds):
    seconds, rest = divmod(round(milliseconds), 1000)
    return f'{seconds // 3600:02}:{seconds // 60 % 60:02}:{seconds % 60:02},{rest:03}'


def check(languages):
    try:
        done = subprocess.run(['tesseract', '--list-langs'], stdout=subprocess.PIPE,
                              stderr=subprocess.STDOUT, check=True)
        models = done.stdout.decode(errors='replace').split()
    except FileNotFoundError:
        models = None
    except subprocess.CalledProcessError:  # it has no models at all
        models = []
    found = []
    for language in languages:
        code = TERMINOLOGY.get(language.lower(), language.lower())
        model = neural_model(code)
        found.append(dict(
            language=language, code=code, tesseract=None if models is None else code in models,
            neural=model and model.is_file() and (HOME / 'site-packages/onnxruntime').is_dir()))
    return found


def main(arguments):
    if arguments[0] == '--check':
        print(json.dumps(check(arguments[1:])))
        return
    if arguments[0] == '--language':
        code = arguments[1].lower()
        print(TERMINOLOGY.get(code, code))
        return
    language, sup = arguments[0], Path(arguments[1])
    try:
        neural = Neural(language)
    except Exception as error:
        print(f'ocr: Tesseract only: {error}', file=sys.stderr)
        neural = None
    cues = pictures(sup)
    with ThreadPoolExecutor(3) as pool:
        texts = list(pool.map(lambda cue: read(cue[2], neural, language), cues))
    made = [(start, end, text[0]) for (start, end, _), text in zip(cues, texts) if text[0]]
    out = sup.with_suffix('.srt')
    out.write_text(''.join(f'{n}\n{stamp(start)} --> {stamp(end)}\n{text}\n\n'
                           for n, (start, end, text) in enumerate(made, 1)), encoding='utf-8')
    try:
        report = doubts(cues, texts, language, 2 if neural else 1)
        sup.with_suffix('.json').write_text(json.dumps(report, ensure_ascii=False), encoding='utf-8')
    except Exception as error:  # the text is good without it
        print(f'ocr: no list of doubtful lines: {error}', file=sys.stderr)
    print(f'ocr: {len(made)} subtitles of {len(cues)} pictures', file=sys.stderr)


if __name__ == '__main__':
    main(sys.argv[1:])
