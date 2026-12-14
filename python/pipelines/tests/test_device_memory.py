import unittest

from pipelines.device_memory import GIB, out_of_memory_class, requested_bytes

# torch's message when another program holds the device's memory: the run asked 6 GiB while it held
# 6.55 GiB of its 13.5 GiB budget (job 0696a795, 2026-12-13).
DEVICE_FULL = (
    "CUDA out of memory. Tried to allocate 6.00 GiB. GPU 0 has a total capacity of 23.49 GiB of "
    "which 6.06 GiB is free. Including non-PyTorch memory, this process has 7.00 GiB memory in use. "
    "13.50 GiB allowed; Of the allocated memory 6.53 GiB is allocated by PyTorch"
)


class RequestedBytesTest(unittest.TestCase):
    def test_reads_the_allocation_torch_tried(self):
        self.assertEqual(requested_bytes(DEVICE_FULL), 6 * GIB)
        self.assertEqual(requested_bytes("Tried to allocate 512.00 MiB. GPU 0"), 512 * 1024 ** 2)
        self.assertEqual(requested_bytes("Tried to allocate 20 B."), 20)

    def test_is_none_when_the_message_names_no_allocation(self):
        self.assertIsNone(requested_bytes("CUDA out of memory"))


class OutOfMemoryClassTest(unittest.TestCase):
    def test_the_device_is_busy_when_the_run_was_within_its_budget(self):
        held = int(6.55 * GIB)
        self.assertEqual(out_of_memory_class(DEVICE_FULL, held, 13.5), "device_busy")

    def test_the_budget_ran_out_when_the_run_would_pass_it(self):
        held = int(8 * GIB)
        self.assertEqual(out_of_memory_class(DEVICE_FULL, held, 13.5), "out_of_memory")

    def test_the_budget_ran_out_when_the_message_names_no_allocation(self):
        self.assertEqual(out_of_memory_class("CUDA out of memory", 0, 13.5), "out_of_memory")


if __name__ == "__main__":
    unittest.main()
