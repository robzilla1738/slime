# splits tests.txt on "=== name" and builds each
rm -f /tmp/p/m/t_*.slime
awk '/^=== /{f="/tmp/p/m/t_"$2".slime"; print "//! t" > f; next} {print >> f}' /tmp/p/m/tests.txt
t1(){ n=$(basename $1 .slime); o=$(/home/user/slime/target/release/slime build $1 --lib --target web --release --out /tmp/p/m/o_$n 2>&1); if [ $? = 0 ]; then echo "OK   $n"; else echo "FAIL $n: $(echo "$o" | grep -v '^$' | grep "error\|  -" | head -3 | tr '\n' ' ')"; fi; }
export -f t1; ls /tmp/p/m/t_*.slime | xargs -P4 -I{} bash -c 't1 {}'
