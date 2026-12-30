import unittest

import runner


class Serve(unittest.TestCase):
    def serve(self, ends):
        ran = []

        def run(path):
            ran.append(path)
            return ends[len(ran) - 1]

        return runner.serve(["a\n", "\n", "b\n", "c\n"], run), ran

    def test_runs_each_request_until_they_end(self):
        self.assertEqual(self.serve([0, 0, 0]), (runner.EXIT_DONE, ["a", "b", "c"]))

    def test_bad_input_ends_one_job_only(self):
        self.assertEqual(self.serve([runner.EXIT_BAD_INPUT, 0, 0])[1], ["a", "b", "c"])

    def test_a_broken_process_serves_no_more(self):
        self.assertEqual(self.serve([0, runner.EXIT_OUT_OF_MEMORY, 0]),
                         (runner.EXIT_OUT_OF_MEMORY, ["a", "b"]))


if __name__ == "__main__":
    unittest.main()
