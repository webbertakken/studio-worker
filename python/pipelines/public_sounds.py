"""What public recordings are to CLAP2 on average: numbers alone, no recording (docs/engines/judges.md, "The counting
judge").  Written by scripts/public-sounds.py from PAM's clips (Deshmukh and others, 2024, CC BY 4.0,
https://zenodo.org/records/10737388) with the CLAP2 that counting.py pins."""

import base64

import numpy as np

# How far a statement's likeness wanders from one public recording to the next.
SPREAD = {"sound": 0.0259, "music": 0.0237}

_MEANS = {
    "sound": (
        "nR2dG00aPJceHDkcOhFMhGKkCiKAnQiiMqFgob+dI6AIoDON2RswnEgfY6VspkIhXiF3IA0hZiAEmFqeJBvTCbEfhZ6JGrUOZqNmnAEi"
        "+pwjHOgcqp/glKMgQRWIFBaQNpnJlAKaMh1jDVGkQiIqnAYV+iCGGGonHh4Pk6UYYKB0nbIasBAkHbkieKPBHMEYOSOGFk8cPpxFnOiZ"
        "Y56vH/OhpaFoqGEi8p8IGRSdfpwdDtCU4JSxnQUbJZoFFZ2etR/jHtuiXyG3Eyibvhj9mKqcSiQOHokhU5xqH6AaCJaOkxMlJaK0oNOe"
        "Qx3xIPqiJiI+FvaUoBPNIueW/hh4IaqbNJUAhR0VFiGmoEabMJ5IJyEYog5TnTkhk4w8j8GgoSMfJK8hSZsjEsscd5pOIxyd1qW3kq+c"
        "qaHLHgIgC5yQGC2Qp5jeF0Qj5R5tnIUdpp+LlHOB2JWIGtOKcJJpl2oiTyGFH8+f6SP8og4ghBmvn60c0ZNHpOkgGqT2G8gPbxuoILKh"
        "SI/Yookc7SF7o2ukm53tnrkdIgZgmLMjIiETo9MhP7YgF4UbIwyYFDWklSEpoBwgdZzhDuYc1BwppGodA5z8II+bUCAloiybfpbbnvaf"
        "RqLnnF0kYx9+mpcduiIrmNqjbpnPgJCYp5/3mBsgRZQkobccpqDZofUSJZ4/IrsfAR8VHJqUMSNllVgZX6v8GbqiSp1UpsMiJx6Soroh"
        "EhmoHPcd0J3IG/SgWiJBn9yHnRpXI56dqiLMnbkhThtvhxGbbR66lwuc6xhnFn0dUhmaEy2UwCFnJKUgMZNQIiqYx58Uk7gbEZTQH7QV"
        "ZgfIHRgc4qX+I3oP0RuenrqbOSY5HEGXUJZwpWchP7YXmGSaoJP0IV0fV5p2ojKFniHzF52VZSEMmE2OlxP8olygkxl+ITAayyBzGPYd"
        "KB1KJUuirp1epdQYrBpXGUgs5KCVH3siSCH+oDYjZiFWHmybECCnmk4h9hvkooOS7ZzcmpShHZcwnjuevyYQobgfIZvpoAgatZE8oPeh"
        "tSBfH3YagqPzGDWYbiFUHXKdi58sI8UlEZm/nwiZsCSMouegPKwcHx2cxaHSmGyW3aDOIgmgRB/7H1cXk5twGxEfIR1+m/chwB1bpd4O"
        "xZyIIcaUQJvJNsOgUpUxIJycfCAroXEc1KElE2WkvaCYGVibqZwXHDylbRNsI66aVhjGoX8kKJgaGL4WXyBSn8kZW5s8GF2hmRpXil2f"
        "NZx4oyecrZFiGPChRQ5zn7+hxRdwn4Whhh55IBAezxgvkWKh1Z1Pl1yipCRTm4IgVhU4meEXFB7No3KcwJ0gHcMhmZb0l8iWtprnGVos"
        "NpofEO8g6JVhKeYWq5QvHRMinRlhISIjRQjxImKZZxFsFBqljiHJIggeiSFXEJMaSxZ7EE6sbxm9kYqUxxyTJMeYoKR0pJeKeZ/bHCSX"
        "PZ4RoEMeIiRNpBQbUaIdoImaSBSnGT6coYqIIrUZEKU0pAwFgZ7BkOybcQ4olVAS5yQZnqmYmByfoMOaEpb2ou4jaZVQJniSCRkVEr8g"
        "YKKZF90chiNkk7ssYJ+KpLUUoRblIrQZZp1VGh2M6p1PmWkYPhS+oXSogpvmGskhB4ndI7Ce2569IA2Wn5VaFbogqSOUnHkN+xkZmXii"
        "OxVWFJ6Yy6AlGM6Ykp7UpQMi3aHbGYKY+Auom/ug26Q2Ii0Ysom1oCMUbqRMpHgUfqxzHIqfG5tVokUdfCKvlbkcmKcsotqfSBx2IG+j"
        "2KCdJ4qRUxopIWqZFKSJm4Oh4Js0H9cciKKuHy+hLSXUIJsiAx52GLEf1hJYIYSdrxgUI18f4iZGHJ+RC6Mvn9ccg4aLIiWQSyGmIXiZ"
        "JhZEHswUtiFBIAibah8FqIUdvw1MhNOdZiCXlHGXwaTRFSyUVyCmGugcpx6RoqAcrhtwoLuj/habl9AdmSB7oyefmyCeHial7Zeno0Sc"
        "lxZHo3wh6qNgGSkidpwrmGqbu5ytlWwaQZmSohaeIiQSIiEdlqFqFWWc/ZaZpLKeBSMRoGUXzR+Vmhee7x+BNnEgS5koFtgWEaDlI/yh"
        "YaYGpF6ZC5/wjG4d9JuqlpaaHCGrnboYyJjqnWgj/BwunVIhERDsn3kgvKPgFrygy5YBpQWZ0hhDItCcjyRDGRgdUJx6GhUk6x/7JEQo"
        "6ZhuIImEYhUPpQKanKTujyojLSifGD2iYR8yqQqSE5yikQCdhKUDqI6jkZpTI4Ah/pSvIR+jtxk0H5AZWxVum38VeiIKInCcy6EGGPqU"
        "558LIQwjEiTqHwEg7pEAGR+gWR80H2gjWCC+IZ8kTBzbKDIev5fzHwkBtqIXI+sPDpm4pUiQn5hnH50Yl44AoVkiziBkoZoez505oeSk"
        "PBhjHOONeQltLLUpACXgFxud9yINnRcWeB4TnLii0BxLHGoNRBX4GMsRVyD4GUcd4KCbHOAX/yCclTkeYpsKmgYgFCNnGxEQFaMVGsMT"
        "DZ5lH5CdTg6tHqQYtqTGiBaVApx7DmKkPiXRHvycOZm1JWWZSpMljt2hDBRopUMm"
    ),
    "music": (
        "Vx8Toz0gmqF5GswebglkFByo/SHdmckke6GRl3KaR5+/o1KYSI0XnOYdBKVzpfUPOSM0oJUjvB6DnGugMxmwoBUh05y0GrmTpqQ5GrQj"
        "u6KKHDIeJZc7mecePQ4uHpSZMqDDHyMnIh2lHbGlIx02oUKbfiBeHz6jNySGms0T054/nzIdlZTUIMAiLqD0HoUZXSMKGhKWWZsVnV6Z"
        "ZJ5NIOyhaKMNpN4j8p9pGAqk5JjTk6+ZpZq3mi4bD5u9GKyf9hw0IOoiGB8Slh2arB3MmGGZnyN9GdoeHqEII6chl5uBH+olA6Ekod+h"
        "0B1XISyjJiJAFGmZjhr7I+SW1xMLGmcZs5HjFHgTbSDRoZyi9581IJwhAxRwnfIdB5tOIfWY1SM+Ie0b2R1lDY+ZPaeSJHaegqTfEE+e"
        "7qHYGGQgnaHyGPEYXBQjmO4kXSCgnFkb4KROlZEifqDtIaiS3ZEeF30h3hmtHNiieyJZoR8iaRPWoEwdt51CpCUdUaD1GfcYpCSrnMaZ"
        "P5HzmGQc4CC1oQGku6GXlywTf5PRmpEl+CHEoAgkWba2nzIaCAyMG2mkVyiGo04gxKAVJTogyiHSpBcgURenIIiV1SDxoUOix5Sfn2eh"
        "X53+Bu0keB1shBwgLSPhl5ShCxuGH3CgziBmmYYaYJeboDOdbaTFpt2YO5uzIkcjCyBxHsmZpR8ilKEbSq2KGK2ivJzRpRYi3JsDoHwh"
        "0CQ3IHUiOZxYHP+fTiN0nSqYWhp6JaqT5R4Hng0irB0XFRocehsnmWacZp9blNMj5RlnFB0Qbh2ZIlUlCxWYnocbbZx2kdIfP5XOIKCf"
        "5RZfIN8b0qBUIceXHBUfnHyYQ5yTHDWbkIy+pImeWrYpmVuiuZlsHPAgB520Iw0adZgInTucOSFnnnKXHxJ1nXmf6KQoIsaONxqvHEkf"
        "mhypJp+kAxaApFwOPxfSGt4t9aDOGn0i3RzOGuYioSE0HmeceBAGok8jsBjSofKW/50ZFiek/J1FmzOhQidbpG8dKJvIoegcVpk4oBSg"
        "wB/zHWIVpJ5uCn4DkZ6MGkARXKCYjYMjV5gWoBOW2yGBnDsQgaxAIqKfoyDPmtuVUYaBJkqkWSCXGAoUwxJiGAAhfJuVoPwYjCBdqAkT"
        "RZpEGqGboaPaNhac1JsSIYedvCA6nAEZZ6UrGYukwpuwINSUiRKxoQmkDI7CIw2cQhjdoHklQBWqFEocFiDVocUcJ5wmGwybxR2CmoKj"
        "j5wioJugP5c5GeyYMJxUoVSexSJCpFOj1xw1IwQf6hhgjwSikqHilhKesiJSnWYdnJOpk04PzxyIp/mbzpyrFJMh7x/AngKViRpWGSot"
        "z5tXg+8ca46tK7MXyQ3OIyEkJyReIRki0YmnHjuYRheVIdqkVKWBHhocZiFSmJwdcCCMDnytEBl0obMbzSDZG0GV4qO3otefC5pAIEWX"
        "Rp8Rl3EbtSVQoeCmW6SGobYdpB+cFM2YSBbJIeWNqqV9onUVWaDrkuadp5x6HY4TkSUZnvGXjZvKofGQ6Z1VoyIk8JiQFf4h9R2tHb0d"
        "36PDF8EfhSP+lg4uX6CaocUZLhqMjAUWlJ7DGfiZtJ5Gm3Gi8J9mofWib50WF5ciqpZKI8+dcBj+IDyXBpMSF0UkuSCJmO4GjaJXlx6k"
        "5BomEDuaOp15keOUIqGUo/YkwJmkGOWcbpOkm4GgGSMRHOceWpdioWMYb6XKoP+b16zOFAWcQpIkpZ0glY3FoOccg58kIHibZhwzIP2l"
        "a6FEJTmgcxy8HtUcaKApmMCimxN2INUbZaJGJGeicCZ9IGocUACMGsEc1I0OIieaLxE6HlgaNRmbHM6ZBKUDo6cdCxn9IkSehyAQIcGg"
        "jRigH+sWliKCIqacGyVXnx8gJAmxknmcfSASjSEh4pMfk4ELRSQCmBYg1x5uDVEjlJaunkWgwxdkmAIfviHioeagjSA4mNQkN5p6pa2c"
        "uhP/oEkksaJ4GuYjw51imAGgjZ4MG7KXcJu2oxqZiCNNIKccUKH6m0+fziOHp/eWFCCbnsgYcCKJmI2g6iGXNrEi0pc/ENUZ55yKJCig"
        "CKRnowGcSaIngrUe2RpfnR4UcCCBmZAhwRzbmMgjOx7Dnx4idoyZoA4d2Zz4GVCOiY9BpWmckRmRIeoSUCBBILwdJRk2HEwixR3AJY0p"
        "3ZkdHpscrxaJorcbVaWdHOydAiIcH3OiRyBMn8CXIpwODvSfI6EmGKMlbJxFJDEa/ZjvItSlpxjaHjMYFBVFlvIcMiMQI12hv6D9FRGd"
        "eJ5oIjccjCO3IukjOh3VGNOi8SAvIAUkqyCRIPUk0yBCohsgjpoVHzwYJqPOH+qIfqIlpOqaxhwBpKAadxbAn2wjWiF4n9gYiJwBnlWk"
        "hwtUFe0aXRNZLIcZUCRnFiShWCXiohQYDxxeoG6iXpo3H86hiRgzHQQZFR8wG4IgDqEUG7MeNppHkRYerJ1+mHEWZyQGIP0USKG2GfIc"
        "1Z5blGeiwaMqHOcafqXSGESZYoaAlNijYiRJIMSgSBmzHkiUZJgkmTujsxIFo5Ak"
    ),
}


def mean(subject):
    """The mean embedding of public recordings of a sound or of music."""
    return np.frombuffer(base64.b64decode(_MEANS[subject]), dtype="<f2").astype(np.float32)
