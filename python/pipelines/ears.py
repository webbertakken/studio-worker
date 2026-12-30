"""The ears of a talking judge: a take is heard once and kept, each question is asked of what was kept, and
the answer is read from the odds of the first word.  A model adds how it takes sound in."""

from . import asking

# The most tokens of all the copies of a take that are asked at once: what bounds their memory.
MOST_TOKENS = 12_000


class Ears:
    """A chat model that hears.  A take and everything before it is the prefix, kept in the model's cache; a
    question is a short tail after it, cut off again, so no question sees another."""

    speaks = True
    SYSTEM = "You are a helpful assistant."
    # Between the take and the words.
    GAP = ""

    def _set_words(self, tokenizer):
        self.tokenizer = tokenizer
        self.yes = asking.answer_ids(self._ids, asking.YES)
        self.no = asking.answer_ids(self._ids, asking.NO)
        self.end = self._ids("<|im_end|>")[0]

    def _ids(self, text):
        return self.tokenizer.encode(text, add_special_tokens=False)

    def _opening(self):
        return self._ids(f"<|im_start|>system\n{self.SYSTEM}<|im_end|>\n<|im_start|>user\n")

    def hear(self, wave):
        """What the model keeps of a take: its cache."""
        raise NotImplementedError

    def _follow(self, rows, memory):
        """The logits after each token of `rows`, equally long rows of tokens that join the cache, a row each."""
        raise NotImplementedError

    def question(self, ask):
        return asking.question(ask)

    def odds(self, memory, asks):
        """The probability of yes to each question.  They go through together, each on its own copy of the take."""
        tails = [self._ids(f"{self.GAP}{self.question(ask)}<|im_end|>\n<|im_start|>assistant\n") for ask in asks]
        found = []
        for some in asking.batches(tails, memory.get_seq_length(), MOST_TOKENS):
            longest = max(map(len, some))
            # What stands behind a row's last word is never looked back at from it.
            rows = [row + [self.end] * (longest - len(row)) for row in some]
            logits = self._follow(rows, self._copies(memory, len(some)))
            for index, row in enumerate(some):
                last = logits[index, len(row) - 1].float().cpu()
                found.append(round(asking.yes_probability(last, self.yes, self.no), 5))
        return found

    @staticmethod
    def _copies(memory, count):
        """The cache as `count` equal rows.  The one that is kept stays as it is."""
        from transformers import DynamicCache

        copies = DynamicCache()
        for index, layer in enumerate(memory.layers):
            copies.update(layer.keys.expand(count, -1, -1, -1), layer.values.expand(count, -1, -1, -1), index)
        return copies

    def _turns(self, turns, begun=""):
        """The person's words and the model's own, by turns, the person last; the answer opens with `begun`."""
        words = self.GAP + turns[0]
        for index, turn in enumerate(turns[1:], start=1):
            speaker = "assistant" if index % 2 else "user"
            words += f"<|im_end|>\n<|im_start|>{speaker}\n{turn}"
        return self._ids(f"{words}<|im_end|>\n<|im_start|>assistant\n{begun}")

    def choose(self, memory, turns, words):
        """The word of `words` the model is likeliest to answer with, read from its first token."""
        length = memory.get_seq_length()
        logits = self._follow([self._turns(turns)], memory)[0, -1]
        memory.crop(length)
        return max(words, key=lambda word: float(logits[self._ids(word)[0]]))

    def say(self, memory, turns, begun=""):
        """What the model says after `turns` and what its answer has `begun` with."""
        length = memory.get_seq_length()
        logits = self._follow([self._turns(turns, begun)], memory)[0, -1]
        said = []
        while len(said) < asking.NOTE_TOKENS:
            token = int(logits.argmax())
            if token == self.end:
                break
            said.append(token)
            logits = self._follow([[token]], memory)[0, -1]
        memory.crop(length)
        return self.tokenizer.decode(said, skip_special_tokens=True).strip()
