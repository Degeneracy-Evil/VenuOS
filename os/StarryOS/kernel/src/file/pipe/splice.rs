use super::*;

/// The ring owns copied bytes, including vmsplice(GIFT) buffers. Linux
/// permits a copy instead of moving user pages. Never retain user pointers.
impl Pipe {
    pub(crate) fn splice_write(&self, src: &mut IoSrc, nowait: bool) -> StarryResult<usize> {
        let result = self.write_with_broken_pipe_handler(src, raise_pipe, nowait, true);
        if matches!(result,Ok(n) if n>0) {
            self.shared.listeners.notify(true);
        }
        result
    }

    pub(crate) fn transfer(
        &self,
        out: &Pipe,
        len: usize,
        nowait: bool,
        consume: bool,
    ) -> StarryResult<usize> {
        if !self.is_read() || !out.is_write() {
            return Err(StarryError::BadFileDescriptor);
        }
        if Arc::ptr_eq(&self.shared, &out.shared) {
            return Err(StarryError::InvalidInput);
        }
        if len == 0 {
            return Ok(0);
        }
        enum Step {
            Done(usize),
            Read,
            Write,
            Broken,
        }
        let copy = |src: &mut PipeState, dst: &mut PipeState| {
            if src.buffer.is_empty() {
                return if src.writers == 0 {
                    Step::Done(0)
                } else {
                    Step::Read
                };
            }
            if dst.readers == 0 {
                return Step::Broken;
            }
            if !dst.has_free_buffer() {
                return Step::Write;
            }
            // Reserve a destination slot for each source fragment before
            // consuming input. Preserve packets even across ring wraparound.
            let (left, right) = src.buffer.as_slices();
            let mut n = 0;
            for b in &src.buffers {
                if n == len || !dst.has_free_buffer() {
                    break;
                }
                let count = b.length.min(len - n);
                let end = n + count;
                if n < left.len() {
                    dst.buffer.push_slice(&left[n..end.min(left.len())]);
                }
                if end > left.len() {
                    dst.buffer
                        .push_slice(&right[n.saturating_sub(left.len())..end - left.len()]);
                }
                dst.buffers.push_back(PipeBuffer {
                    offset: b.offset,
                    length: count,
                    packet: b.packet,
                });
                n = end;
            }
            if consume {
                // SAFETY: n counts a prefix copied from the occupied slices.
                unsafe { src.buffer.advance_read_index(n) };
                src.consume(n);
            }
            Step::Done(n)
        };
        loop {
            // Reverse-direction splices acquire the same two locks in
            // the same order. Neither user access nor sleep inside them.
            let step = if Arc::as_ptr(&self.shared) < Arc::as_ptr(&out.shared) {
                self.shared
                    .update_state(|src| out.shared.update_state(|dst| copy(src, dst)))
            } else {
                out.shared
                    .update_state(|dst| self.shared.update_state(|src| copy(src, dst)))
            };
            let input = match step {
                Step::Done(n) => {
                    if n > 0 {
                        wake_pipe_waiter_sync(&out.shared.wait_rx, IoEvents::IN);
                        out.shared.listeners.notify(true);
                        if consume {
                            wake_pipe_waiter_sync(&self.shared.wait_tx, IoEvents::OUT);
                            self.shared.listeners.notify(false);
                        }
                        if self.shared.readiness().read_wait_ready() {
                            wake_pipe_waiter_sync(&self.shared.wait_rx, IoEvents::IN);
                        }
                    }
                    return Ok(n);
                }
                Step::Broken => {
                    raise_pipe();
                    return Err(StarryError::BrokenPipe);
                }
                Step::Read => true,
                Step::Write => false,
            };
            if nowait || self.nonblocking() || out.nonblocking() {
                return Err(StarryError::WouldBlock);
            }
            let task = current_user_task();
            if task.take_interrupt() {
                return Err(StarryError::Interrupted);
            }
            if input {
                self.shared
                    .wait_rx
                    .wait_until(|| self.shared.readiness().read_wait_ready() || task.interrupted());
            } else {
                out.shared
                    .wait_tx
                    .wait_until(|| out.shared.readiness().write_wait_ready() || task.interrupted());
            }
        }
    }
}
