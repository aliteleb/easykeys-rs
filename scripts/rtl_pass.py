# One-off: counter-mirror text-like elements so the window can be mirrored
# for right-to-left languages (Theme.flip on the window's content).
import re, sys
FILES = ['ui/app.slint', 'ui/widgets.slint', 'ui/pages/home.slint', 'ui/pages/profile.slint', 'ui/pages/macros.slint', 'ui/pages/other.slint']
ELEM = re.compile(r'(?<![\w-])(Text|TextInput|Image|LineEdit|ComboBox)(\s*)\{')

def block_end(s, i):
    # s[i] == '{'; returns index of matching '}'
    depth, j, ins = 0, i, False
    while j < len(s):
        c = s[j]
        if ins:
            if c == chr(92): j += 1
            elif c == '"': ins = False
        elif c == '"': ins = True
        elif c == '{': depth += 1
        elif c == '}':
            depth -= 1
            if depth == 0: return j
        j += 1
    raise ValueError('unbalanced')

def top_level(body):
    # the body text with nested {...} blanked out
    out, depth, ins = [], 0, False
    for c in body:
        if ins:
            out.append(c if depth == 0 else ' ')
            if c == '"': ins = False
            continue
        if c == '"': ins = True
        if c == '{': depth += 1
        if depth == 0: out.append(c)
        else: out.append(' ')
        if c == '}': depth -= 1
    return ''.join(out)

for f in FILES:
    s = open(f, encoding='utf-8').read()
    pos, n = 0, 0
    while True:
        m = ELEM.search(s, pos)
        if not m: break
        start = m.start()
        line_start = s.rfind('\n', 0, start) + 1
        before = s[line_start:start]
        if 'inherits' in before or 'import' in before or '//' in before:
            pos = m.end(); continue
        brace = m.end() - 1
        end = block_end(s, brace)
        body = s[brace + 1:end]
        if 'Theme.flip' in body:
            pos = end; continue
        add = ' transform-scale-x: Theme.flip;'
        kind = m.group(1)
        if kind in ('Text', 'TextInput'):
            top = top_level(body)
            ha = re.search(r'horizontal-alignment\s*:\s*(left|right)\s*;', body)
            if ha and ha.start() == body.find('horizontal-alignment') and 'horizontal-alignment' in top:
                lit = ha.group(1)
                other = 'right' if lit == 'left' else 'left'
                rep = 'horizontal-alignment: Theme.rtl ? TextHorizontalAlignment.%s : TextHorizontalAlignment.%s;' % (other, lit)
                body = body[:ha.start()] + rep + body[ha.end():]
            elif 'horizontal-alignment' not in top:
                add += ' horizontal-alignment: Theme.rtl ? TextHorizontalAlignment.right : TextHorizontalAlignment.left;'
        s = s[:brace + 1] + add + body + s[end:]
        n += 1
        pos = brace + 1 + len(add) + len(body)
    open(f, 'w', encoding='utf-8').write(s)
    print(f, n)
