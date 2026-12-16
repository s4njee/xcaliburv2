"""What ocr.py makes of two readings of one line. Run by tests/ocr.rs; needs only Python."""
import pathlib
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).parent.parent / 'src'))
import ocr


def final(neural, tesseract, language='eng'):
    clean = lambda text: ocr.letters_i(ocr.straight(text), language)
    return ocr.letters_i(ocr.settle(clean(neural), clean(tesseract), language), language)


# Both readers see a bar or a small l where the disc has a capital I.
for text, expected in {
    '| waited too long.': 'I waited too long.', 'so was |I.': 'so was I.', "l'm here": "I'm here",
    'You think l can': 'You think I can', 'All right, Al.': 'All right, Al.', 'El Ml': 'El MI',
    'AlP, SlBO, MRls': 'AIP, SIBO, MRIs', 'Dr. HadIey': 'Dr. Hadley', "We'Il go": "We'll go",
    "I'l fix it": "I'll fix it", 'McIntyre III': 'McIntyre III', 'DVDs': 'DVDs',
}.items():
    assert final(text, text) == expected, (text, final(text, text))
assert final('El antídoto', 'El antídoto', 'spa') == 'El antídoto'

for neural, tesseract, expected in [
    # The recogniser is right about most words ...
    ('- Oh, 90?', '- Oh, 907', '- Oh, 90?'), ('Biopsy me!', 'Biopsy mel', 'Biopsy me!'),
    ('Do I?', 'Do 1?', 'Do I?'), ('And voilà!', 'And voila!', 'And voilà!'),
    ('se va a ir.', 'se va air.', 'se va a ir.'), ('¿Todo bien?', '¿ Todo bien?', '¿Todo bien?'),
    # ... and Tesseract about marks, spaces after dots, and capitals in odd places.
    ('"cause I', '"\'cause I', '"\'cause I'), ('"preguntar"\' me', '"preguntar" me', '"preguntar" me'),
    ('"Design."', '"Design.', '"Design."'), ("Don't...Don't...", "Don't... Don't...", "Don't... Don't..."),
    ('I quote..', 'I quote...', 'I quote...'), ('HouSe?', 'House?', 'House?'),
    ('an NcV test', 'an NCV test', 'an NCV test'), ('a PNp boy', 'a PNP boy', 'a PNP boy'),
    ('THIRTEEN: So We need', 'THIRTEEN: So we need', 'THIRTEEN: So we need'),
    ('Undisclosed Iocation.', 'Undisclosed location.', 'Undisclosed location.'),
    ('"Iove"?', '"love"?', '"love"?'),
]:
    assert final(neural, tesseract) == expected, (neural, tesseract, final(neural, tesseract))

# In these languages Tesseract has the better letters, and the recogniser the better dots.
for language, neural, tesseract, expected in [
    ('dan', 'Det kan vi fà den til.', 'Det kan vi få den til.', 'Det kan vi få den til.'),
    ('dan', 'Jeg kan fortæelle det', 'Jeg kan fortælle det', 'Jeg kan fortælle det'),
    ('nor', 'Vær sà god.', 'Vær så god.', 'Vær så god.'), ('nor', '-À fà', '-Å få', '-Å få'),
    ('nor', 'rett hjemmefra.', 'rett hjemmetra.', 'rett hjemmefra.'),
    ('swe', 'Varsàgod. Hallã?', 'Varsågod. Hallå?', 'Varsågod. Hallå?'),
    ('fin', 'En tietä missã.', 'En tietää missä.', 'En tietää missä.'),
    ('tur', 'Yüzde altmi sekiz.', 'Yüzde altmış sekiz.', 'Yüzde altmış sekiz.'),
    ('tur', 'Günaydin. ¡yi misin?', 'Günaydın. İyi misin?', 'Günaydın. İyi misin?'),
    ('tur', '...geçmiindeki karanlik', '..geçmişindeki karanlık', '...geçmişindeki karanlık'),
    ('tur', 'Enrique, hayir.', 'Enrigue, hayır.', 'Enrique, hayır.'),
    # Not in these.
    ('spa', 'Sí.', 'Si.', 'Sí.'), ('fra', 'Ça va ?', 'Ca va ?', 'Ça va ?'),
    ('fra', 'Pas abîmés...', 'Pas abimés.', 'Pas abîmés...'),
]:
    assert final(neural, tesseract, language) == expected, (neural, tesseract, final(neural, tesseract, language))

# Arabic comes out of the recogniser back to front, without most full stops.
assert ocr.forward('؟ةنحاشلا هذه يف كيأر ام') == 'ما رأيك في هذه الشاحنة؟'
assert ocr.forward('12 (ةفرغلا)') == '(الغرفة) 12'
for neural, tesseract, expected in [
    ('بلىنوعأاً ما', 'بلى. نوعاً ما.', 'بلى. نوعاً ما.'), ('لقد فزت.', '', 'لقد فزت.'),
    ('شكرأ', 'شكراً.', 'شكراً.'), ('في منزلهما،', 'في منزلهماء', 'في منزلهما،'),
    ('فيم ستضعه؟', 'فيم *مَ. 1 ؟', 'فيم ستضعه؟'), ('ـ مرحبأً', '- مرحباً.', '- مرحباً.'),
]:
    assert ocr.settle_arabic(neural, tesseract) == expected, (neural, tesseract, ocr.settle_arabic(neural, tesseract))

assert ocr.stamp(3723004.4) == '01:02:03,004'
print('ok')
