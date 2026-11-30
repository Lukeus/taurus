"""Word frequency for short texts."""

import re

_WORD = re.compile(r"[A-Za-z']+")


def count_words(text):
    """How often each word appears, ignoring case and punctuation."""
    counts = {}
    for word in _WORD.findall(text):
        word = word.lower()
        counts[word] = counts.get(word, 0) + 1
    return counts


def top_words(text, n):
    """The `n` most frequent words, most frequent first; ties alphabetical."""
    counts = count_words(text)
    ranked = sorted(counts.items(), key=lambda kv: (-kv[1], kv[0]))
    return [word for word, _ in ranked[:n]]
