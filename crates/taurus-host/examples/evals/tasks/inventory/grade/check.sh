# The tests were copied back over the model's copy before this runs, so a
# model that edited them is graded against the real ones.
out=$(python3 -m unittest -q test_inventory 2>&1)
status=$?
echo "$out" | tail -3
ran=$(echo "$out" | sed -n 's/^Ran \([0-9]*\) test.*/\1/p')
# An import error runs one synthetic test, not the 25 real ones.
if [ "$ran" != "25" ]; then
  echo "score: 0/25"
  exit 1
fi
broken=$(echo "$out" | sed -n 's/^FAILED (\(.*\))/\1/p' | tr -c '0-9\n' ' ' | awk '{s=0; for (i=1;i<=NF;i++) s+=$i; print s}')
echo "score: $((25 - ${broken:-0}))/25"
exit $status
