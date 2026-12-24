# What the machine does with this commit. $1 is the folder for the answer.
rm -rf target/one
python3 engine/tools/verify.py --rattle .local/rattle --out target/one --only goals proof --crates lemma_file lemma_restart
cp -r target/one/goals target/one/logs target/one/summary.md "$1"/ 2>/dev/null
