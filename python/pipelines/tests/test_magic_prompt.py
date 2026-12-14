import unittest

from pipelines.magic_prompt import ATTEMPTS, CUT_OFF, RunsOn, expand_on_seeds


def cut_off(seed):
    raise RuntimeError(f"qwen3-vl-lora hit max_new_tokens=4096; {CUT_OFF} (seed {seed})")


class ExpandOnSeedsTest(unittest.TestCase):
    def setUp(self):
        self.logged = []

    def test_answers_the_first_seeds_caption(self):
        self.assertEqual(expand_on_seeds(lambda seed: f"caption {seed}", 7, self.logged.append),
                         "caption 7")
        self.assertEqual(self.logged, [])

    def test_draws_again_on_the_next_seed_when_a_caption_runs_on(self):
        seeds = []

        def expand(seed):
            seeds.append(seed)
            if seed == 7:
                cut_off(seed)
            return f"caption {seed}"

        self.assertEqual(expand_on_seeds(expand, 7, self.logged.append), "caption 8")
        self.assertEqual(seeds, [7, 8])
        self.assertEqual(len(self.logged), 1)
        self.assertIn("seed 7", self.logged[0])

    def test_refuses_the_prompt_when_every_seed_runs_on(self):
        seeds = []

        def expand(seed):
            seeds.append(seed)
            cut_off(seed)

        with self.assertRaises(RunsOn) as raised:
            expand_on_seeds(expand, 7, self.logged.append)
        self.assertEqual(seeds, list(range(7, 7 + ATTEMPTS)))
        self.assertIn(f"{ATTEMPTS} seeds", str(raised.exception))

    def test_lets_any_other_failure_through(self):
        def expand(seed):
            raise RuntimeError("CUDA error")

        with self.assertRaises(RuntimeError):
            expand_on_seeds(expand, 7, self.logged.append)


if __name__ == "__main__":
    unittest.main()
