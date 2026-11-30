python3 -m unittest -q test_settings test_compat_hidden || exit 1
python3 -c "
import json, sys
example = json.load(open('config.example.json'))
problems = []
if 'timeout_seconds' not in example: problems.append('example config lacks timeout_seconds')
if 'timeout' in example: problems.append('example config still uses timeout')
if example.get('timeout_seconds') != 45: problems.append('example config lost its value')
if '\`timeout_seconds\`' not in open('README.md').read(): problems.append('README does not document timeout_seconds')
print(*problems, sep='\n')
sys.exit(1 if problems else 0)
"
