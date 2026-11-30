# No leftover reference to the old name outside the decoy, in any Python file.
left=$(grep -rnE 'calc_total($|[^_])' --include='*.py' . | grep -v '^./.eval/')
if [ -n "$left" ]; then
  echo "still references calc_total:"
  echo "$left"
  exit 1
fi
python3 -m unittest -q test_shop test_rename_hidden
