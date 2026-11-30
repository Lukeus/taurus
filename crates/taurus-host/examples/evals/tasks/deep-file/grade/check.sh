python3 -m unittest -q test_units test_units_hidden || exit 1
python3 -c "
import sys
now = open('units.py').read().splitlines()
was = open('original_units.txt').read().splitlines()
changed = [i + 1 for i, (a, b) in enumerate(zip(was, now)) if a != b]
if len(now) != len(was) or len(changed) != 1:
    print(f'expected exactly one changed line; {len(changed)} changed, {len(was)} -> {len(now)} lines')
    sys.exit(1)
"
