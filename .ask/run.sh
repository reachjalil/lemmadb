# What the machine does with this commit. $1 is the folder for the answer.
rm -rf target/one
python3 engine/tools/verify.py --rattle .local/rattle --out target/one --only goals faults --crates lemma_file
cp -r target/one/goals target/one/logs target/one/summary.md target/one/faults.json "$1"/ 2>/dev/null
