#!/bin/bash
cd $STUDY/ai-skills-copy || exit 1
for p in project-website python-project typescript-application vulnerabilities-scan webapp-project github-workflows/std; do
  echo "$p: refs-mentions=$(grep -o 'references/' $p/SKILL.md | wc -l) scripts-mentions=$(grep -o 'scripts/' $p/SKILL.md | wc -l) template-mentions=$(grep -oE 'templates?/' $p/SKILL.md | wc -l) llms-mentions=$(grep -c 'llms' $p/SKILL.md) distinct-reference-files=$(grep -oE 'references/[A-Za-z0-9_.-]+' $p/SKILL.md | sort -u | wc -l) of $(ls $p/references 2>/dev/null | wc -l)"
done
