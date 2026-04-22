/// Ring buffer capacity (2 seconds @ 48kHz = 96000 samples)
pub const RING_BUFFER_CAPACITY: usize = 96000;

/// Ring buffer internal state
pub struct AudioCaptureInner {
    pub ring_buffer: Vec<f32>,
    pub write_pos: usize,
    pub total_written: u64,
    /// Stream read position (in total_written units)
    pub stream_read_pos: u64,
}

impl AudioCaptureInner {
    pub fn new() -> Self {
        Self {
            ring_buffer: vec![0.0; RING_BUFFER_CAPACITY],
            write_pos: 0,
            total_written: 0,
            stream_read_pos: 0,
        }
    }

    /// Write mono-converted samples to the ring buffer
    pub fn write_samples(&mut self, samples: &[f32]) {
        for &sample in samples {
            self.ring_buffer[self.write_pos] = sample;
            self.write_pos = (self.write_pos + 1) % RING_BUFFER_CAPACITY;
            self.total_written += 1;
        }
    }

    /// Read the latest N samples from the ring buffer
    pub fn read_latest(&self, num_samples: usize) -> Vec<f32> {
        let num_samples = num_samples.min(RING_BUFFER_CAPACITY);
        let available = (self.total_written as usize).min(RING_BUFFER_CAPACITY);
        let actual_samples = num_samples.min(available);

        if actual_samples == 0 {
            return Vec::new();
        }

        let mut result = Vec::with_capacity(actual_samples);
        let start_pos =
            (self.write_pos + RING_BUFFER_CAPACITY - actual_samples) % RING_BUFFER_CAPACITY;

        for i in 0..actual_samples {
            result.push(self.ring_buffer[(start_pos + i) % RING_BUFFER_CAPACITY]);
        }

        result
    }

    /// Return the number of unread samples for streaming
    pub fn unread_samples(&self) -> usize {
        if self.total_written <= self.stream_read_pos {
            return 0;
        }
        let unread = self.total_written - self.stream_read_pos;
        // Cap at ring buffer capacity (data loss if exceeded)
        unread.min(RING_BUFFER_CAPACITY as u64) as usize
    }

    /// Streaming read: return the next N contiguous samples (no overlap)
    pub fn read_stream(&mut self, num_samples: usize) -> Vec<f32> {
        let available = self.unread_samples();
        let to_read = num_samples.min(available);

        if to_read == 0 {
            return Vec::new();
        }

        // Jump to oldest valid position if read position was overwritten
        if self.total_written > RING_BUFFER_CAPACITY as u64 {
            let oldest_valid = self.total_written - RING_BUFFER_CAPACITY as u64;
            if self.stream_read_pos < oldest_valid {
                self.stream_read_pos = oldest_valid;
            }
        }

        // Convert logical position to buffer index
        let buffer_start = (self.stream_read_pos % RING_BUFFER_CAPACITY as u64) as usize;

        let mut result = Vec::with_capacity(to_read);
        for i in 0..to_read {
            result.push(self.ring_buffer[(buffer_start + i) % RING_BUFFER_CAPACITY]);
        }

        // Advance read position
        self.stream_read_pos += to_read as u64;

        result
    }

    /// Reset stream read position (sync to current write position)
    pub fn reset_stream_position(&mut self) {
        self.stream_read_pos = self.total_written;
    }

    /// Clear and reset the buffer
    pub fn clear(&mut self) {
        self.ring_buffer.fill(0.0);
        self.write_pos = 0;
        self.total_written = 0;
        self.stream_read_pos = 0;
    }
}
