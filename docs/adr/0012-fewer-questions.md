# Do not ask about what the user just ordered, or what Hotrod just made

The first day of use produced too many questions: making and deleting one small project took five approvals and three passwords. Questions that are always answered yes teach people to stop reading them, so each one has to earn its place. These no longer ask:

- **A plain order.** "Please stop librewolf" closes it, and "delete the greenleaves folder" deletes it (kept for 30 days). Fixed rules check the user's latest message for a verb followed by the full name, and turn down questions, doubts and conditions. The model has no say.
- **What Hotrod made in this conversation.** Nothing of the user's is at stake there. Diffs are still shown.
- **A folder the user has said yes to**, for the conversation or always. This is the **free-edit directory** from the plan, given as an answer rather than a setting. It extends [ADR 4](0004-code-edits-ask-with-a-diff.md).

"Always" is no longer repeated back in a second question. The first one now says what a wider yes would cover, and a notice says what was saved.

## Consequences

- Root still needs a yes and the password every time, but it is refused for the user's own files. Most root questions came from Hotrod taking a read-only sandbox for a broken disk.
- Dotted folders such as `.git` and `.config` always ask, because programs act on what is in them.
- Deleting or moving a whole folder is never covered by an earlier yes.
- A command that changes files can at most be allowed again word for word in the same conversation.
