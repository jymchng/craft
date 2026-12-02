#!/bin/bash
# README test vectors, checked with the independent implementation.
S=$STUDY
V=$S/fixtures/vectors
rm -rf "$V"; mkdir -p "$V/none" "$V/hi" "$V/two/docs"
printf '# hi\n' > "$V/hi/SKILL.md"
printf 'a\n' > "$V/two/SKILL.md"
printf 'b\n' > "$V/two/docs/b.md"
echo "vector                          README                                                            ours"
printf '%-30s  %s  %s\n' "none" e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855 "$(python3 -I $S/scripts/skillhash.py $V/none)"
printf '%-30s  %s  %s\n' "SKILL.md='# hi\\n'" 93c36952d8843b33e68ae970ebabcc03e1687c9bb0dd1ecaf357060318952f55 "$(python3 -I $S/scripts/skillhash.py $V/hi)"
printf '%-30s  %s  %s\n' "SKILL.md='a\\n', docs/b.md='b\\n'" b22c4d22aa319d2924312fa18fcbfedc88fa89c74dbd8f298c683e1caf7b7f24 "$(python3 -I $S/scripts/skillhash.py $V/two)"
echo "printf-form of vector 3 (sha256sum):"
printf 'SKILL.md\0002\000a\ndocs/b.md\0002\000b\n' | sha256sum
