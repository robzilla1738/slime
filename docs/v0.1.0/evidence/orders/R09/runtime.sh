set -eu
cd runtime/slime-rt-tasks
out=../../target/r09
opts=(-std=c11 -O2 -Wall -Wextra -Werror -pedantic -pthread)
for suite in test_slime_tasks test_slime_tasks_{io,nested,v007,wakeup}; do
 clang "${opts[@]}" slime_tasks.c "$suite.c" -lm -o "$out/$suite"
 "$out/$suite"
done
for suite in test_slime_tasks_{fiber_cache,lifetime,queue}; do
 clang "${opts[@]}" "$suite.c" -lm -o "$out/$suite"
 "$out/$suite"
done
clang "${opts[@]}" -O1 -g -fsanitize=address,undefined -fno-sanitize-recover=all -fno-omit-frame-pointer slime_tasks.c tests/r09_limits.c -lm -o "$out/limits_asan"
"$out/limits_asan"
