; Device contract. Only the foreground calls Slime code. An interrupt owns
; peripheral input, publishes one byte and never overwrites a pending sample.
; Slot 0 is idle, 1..256 denote all possible input bytes.
@slot = internal global i32 0, align 4
@misses = internal global i32 0, align 4
@panic_code = global i32 0, align 4

declare void @device_init()
declare void @led(i32)
declare void @uart_put(i32)
declare i32 @device_sample()
declare i32 @step(i32, i32)
declare void @panic_halt() noreturn
declare i32 @stack_watermark()

define void @__slime_trap(i32 %code) noreturn nounwind {
  store volatile i32 %code, ptr @panic_code, align 4
  call void @panic_halt()
  unreachable
}

define void @on_tick() nounwind {
  %pending = load atomic i32, ptr @slot acquire, align 4
  %free = icmp eq i32 %pending, 0
  br i1 %free, label %poll, label %late
late:
  ; Only this ISR writes the deadline counter.
  %n = load atomic i32, ptr @misses monotonic, align 4
  %next = add i32 %n, 1
  store atomic i32 %next, ptr @misses monotonic, align 4
  ret void
poll:
  %byte = call i32 @device_sample()
  %present = icmp ult i32 %byte, 256
  br i1 %present, label %publish, label %done
publish:
  %packet = add i32 %byte, 1
  store atomic i32 %packet, ptr @slot release, align 4
  br label %done
done:
  ret void
}

define internal void @hex(i32 %word) nounwind {
entry:
  br label %digit
digit:
  %shift = phi i32 [28, %entry], [%next, %digit]
  %v = lshr i32 %word, %shift
  %n = and i32 %v, 15
  %dec = icmp ult i32 %n, 10
  %base = select i1 %dec, i32 48, i32 55
  %ch = add i32 %n, %base
  call void @uart_put(i32 %ch)
  %next = sub i32 %shift, 4
  %end = icmp eq i32 %shift, 0
  br i1 %end, label %done, label %digit
done:
  ret void
}

define void @boot() noreturn nounwind {
entry:
  call void @device_init()
  call void @uart_put(i32 62)
  br label %wait
wait:
  %state = phi i32 [0, %entry], [%state, %wait], [%result, %process]
  %pending = load atomic i32, ptr @slot acquire, align 4
  %free = icmp eq i32 %pending, 0
  br i1 %free, label %wait, label %process
process:
  %sample = sub i32 %pending, 1
  %result = call i32 @step(i32 %state, i32 %sample)
  call void @led(i32 %result)
  store atomic i32 0, ptr @slot release, align 4
  %high = call i32 @stack_watermark()
  %late = load atomic i32, ptr @misses monotonic, align 4
  call void @hex(i32 %result)
  call void @uart_put(i32 32)
  call void @hex(i32 %high)
  call void @uart_put(i32 32)
  call void @hex(i32 %late)
  call void @uart_put(i32 10)
  br label %wait
}
