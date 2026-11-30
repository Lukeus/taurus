python3 - <<'PY' || exit 1
import sys
raw = open("queue_limits.py", "rb").read()
original = open("original_queue_limits.txt", "rb").read()
problems = []
lines = raw.split(b"\r\n")
if b"\n" in raw.replace(b"\r\n", b""):
    problems.append("has bare LF line endings")
if any(line.startswith(b" ") for line in lines):
    problems.append("has lines indented with spaces")
kept = [l for l in original.split(b"\r\n") if l != b"MAX_ITEMS = 50"]
# Every other original line still there, in order.
it = iter(lines)
if not all(any(l == k for l in it) for k in kept):
    problems.append("changed or reordered lines it wasn't asked to")
if b"MAX_ITEMS = 100" not in lines:
    problems.append("MAX_ITEMS is not 100")
ns = {}
exec(compile(raw.decode(), "queue_limits.py", "exec"), ns)
try:
    assert ns["remaining"](list(range(99))) == 1
    assert ns["is_full"](list(range(100))) is True
    assert ns["is_full"](list(range(99))) is False
    assert ns["is_full"]([]) is False
    assert ns["describe"]([1]) == "1/100 jobs"
except Exception as error:
    problems.append(f"behavior: {error!r}")
src = raw.decode()
if src.find("def is_full") < src.find("def remaining"):
    problems.append("is_full is not after remaining")
for p in problems:
    print(p)
sys.exit(1 if problems else 0)
PY
