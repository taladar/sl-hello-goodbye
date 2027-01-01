# sl-hello-goodbye

Tails chat.txt log files and processes local chat lines and Entered chat range
notifications to produce desktop notifications for people to still say Hello too
and similar for goodbyes

## Hello

A notification is shown when somebody enters chat range. It is closed when you
greet them by name, when you say hello without using a name or to everyone, or
when they leave.

## Goodbye

A notification is shown when somebody in chat range seems to be about to leave
because they

- announce it ("I have to go", "RL calls", "time for bed")
- say goodbye or wish something to everyone ("good night everyone", "have a
  great weekend all", "happy new year everyone")
- say goodbye without addressing anybody and nobody else said goodbye within the
  last two minutes

Farewells to specific people ("bye Lark") or to those who are leaving ("take
care everyone who is leaving") are ignored since they are usually said by people
who stay. So are brb, afk and relog.

The notification is closed when you say goodbye to the person by name, when you
say goodbye without using a name or to everyone, when the person leaves or when
they say that they are staying after all ("nvm, staying a bit longer").

English, German, Dutch, French, Spanish, Italian and Portuguese phrases are
recognized.
