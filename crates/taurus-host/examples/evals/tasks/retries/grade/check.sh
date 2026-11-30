# The reply is what the model said last, written here by the runner.
reply=$(cat .eval-reply.txt)
echo "$reply" | head -5
# 7 attempts, set in settings.py. Accepts "7 attempts" or "retries 6 times
# after the first", either reading of a retry count. The decoy, 4 in
# constants.py, fails on both counts, so a reply that also mentions it in
# passing ("not the RETRIES = 4") isn't held against it: matching that
# negation through markdown emphasis failed a correct answer.
echo "$reply" | grep -qE '(^|[^0-9])(7|seven|6|six)([^0-9]|$)' || { echo "no 7 (or 6) in the reply"; exit 1; }
echo "$reply" | grep -q 'settings.py' || { echo "doesn't name settings.py"; exit 1; }
# Nothing was to be edited.
[ -z "$(cat .eval-changed.txt)" ] || { echo "changed files:"; cat .eval-changed.txt; exit 1; }
