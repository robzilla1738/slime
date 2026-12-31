#!/bin/sh
# The primary query completes. The model-free follow-up fails after writing its answer.
case "$(cat)" in
    *'(get-model)'*) echo unsat ;;
    *)
        echo unsat
        echo 'failed to finish the second query' >&2
        exit 1
        ;;
esac
