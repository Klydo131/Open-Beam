# 12. Check two lists

Much careful work comes down to laying one list beside another:

| First list | Second list | You find |
|---|---|---|
| Agreed prices | Carrier's invoice | Overcharges, and charges for things you never shipped |
| Orders placed | Goods received | Short deliveries and missing orders |
| Stock in the system | Stock counted | Differences to count again |
| Shipments sent | Proofs of delivery | Deliveries nobody has confirmed |

## Start from a ready-made check

Open **Check two lists** and select **A freight invoice**, **Goods received** or
**A stock count**. It says which two files you need and what to look out for,
then suggests the columns to compare.

The suggestion comes from the English names of the columns, such as
`shipment_no` or `Invoice Total`. Look at it before you select **Check**: a wrong
column gives a wrong answer that looks right. When the names do not settle it,
nothing is suggested and you choose.

No difference to allow is suggested either. How much is too little to matter
is for your company or your contract to say.

## Check them

1. [Add both files](07-add-share-and-export.md#add-a-file) as datasets. A
   statement with a heading and a total can be added
   [as it is](07-add-share-and-export.md#files-with-a-heading-or-totals).
2. In the menu, select **Check two lists** and choose them.
3. Under **Match**, choose the column that names the item in each list, such as
   the order number, and the amounts that should be equal. Leave the amounts
   out to check only which items are there.
   If one number covers several things, such as an order with several parts,
   choose a second column too, such as the part. Otherwise the parts are added
   up, and a missing one can hide behind an extra one.
4. If small differences do not matter, type what to allow: an amount such as
   `5`, or a share of the first amount such as `2%`.
5. Select **Check**.

## Read the result

- **The beam** leans towards the list with more undecided differences. It levels
  as you decide them, and is green when none are left.
- **Agree, different, only in one list**: how many items of each.
- **Why the totals differ**: from the first total to the second, one line for
  each reason. The lines always add up.
- **Probably the same, written differently**: items such as `PO-0012` and
  `PO 12`. They still count as missing. Whether they are the same is yours
  to decide.
- **Items**: the largest differences first. Select an amount to see the rows
  behind it. **Download Excel** holds every item that does not agree.

## Keep it on your home page

Save a check you will need again. Your home page then shows how many items are
still to look into and how much they come to, the largest first. The amount adds
up the size of every undecided difference, whichever way it goes, so an
overcharge and an undercharge do not cancel out. It follows the lists: update
one of them, and the home page has the new figures.

## Guess first

Select **Guess first** instead of **Check** to say what you expect before you see
the result: how many items will not agree, what the second total will be, and
what most of the differences will be. Your guess is then shown beside what the
lists say. Your saved checks can be opened the same way from **Check two lists**.

For someone new, it builds a feel for what is normal. For someone who knows the
lists well, a surprise is a sign that something changed. There is no score, only
you see the guess, and it is not kept. **Skip** goes straight to the result.

## Decide, and say why

Under **Items**, tick the ones you looked into. One decision can cover many, for
example every shipment with the same fuel charge. Then choose:

| Choice | When | What happens |
|---|---|---|
| **Accept** | The difference is fine | It leaves **To look into** |
| **Dispute** | The other side has to correct it | It moves to **Disputed**, with what the disputes come to |
| **Ask** | Someone has to find out | It stays in **To look into**, with the question |

Say why in a few words. The reason is the useful part: someone who joins next
year can read why a charge was accepted, not only that it was.

- **A decision covers the figures you saw.** If an amount changes later, the item
  is back under **To look into**, showing what was decided before, on which
  figures, by whom and why.
- **Nothing is written over.** Changed your mind? Decide again. The earlier
  decision stays under **Earlier**.
- **Everyone who may see both lists sees the decisions**, reasons and names, and
  can add their own. Nobody else does.
- Decisions belong to the two lists and the columns compared. Comparing
  quantities instead of prices, or swapping the two lists, starts afresh.
- Deleting either dataset deletes the decisions with it. Updating one with a new
  file keeps them.

## Follow up what you dispute

A dispute is only worth something once the other side hears of it. Once you
dispute an item, **What came of the disputes** appears under the items:

- **Waiting for a correction**: what they come to, and since when the first has
  waited.
- **Corrected since**: how much smaller the differences are than when you first
  disputed them, and how many items now agree.
- **To look into again**: the figures changed without agreeing, or someone asked
  about them.
- **In neither list any more**: perhaps the charge was dropped, perhaps it is
  just another week's file. The lists cannot say, so it is not counted as
  corrected.

**Download for the other side** makes a file to send: only the disputed items,
both amounts, the difference and your reasons. It leaves out who decided, and
everything you accepted or asked. The reasons are in your own words, so read
them once more before you send it.

Your home page keeps each saved check's disputes in view.

### Set the time limit

Many contracts, and some laws, limit how long you can dispute a bill. If the
second list has a date column, choose it under **Is there a time limit for
disputing?** and type the days your contract gives you. Each item then shows the
last day to dispute it, counted from its own date, so next week's file has its
own limits without setting anything again.

- In the last 7 days, items are listed under **Limit within 7 days**, and a saved
  check moves to the top of your home page, above larger amounts.
- An item on several rows counts from its oldest date. An item without a date, or
  one missing from the second list, has no limit shown.
- Contracts count differently: from the invoice date, from the day you received
  it, or in working days. Open Beam counts calendar days in UTC, and the last day
  counts as in time. If you are unsure, type fewer days.

## Next week

Under the result, name the check and select **Save check**. When the new files
arrive, [update the datasets](07-add-share-and-export.md#update-it-with-a-new-file)
and open the check again: it always reads the lists as they are now. Only you
see your saved checks, and they never show a dataset you may not see.

## How items are matched

- Capitals, and spaces before or after, do not matter: `a-12` is `A-12`.
- A number matches the same number typed as text.
- Leading zeros and punctuation do matter, so `0012` and `12` are different
  items. You are told when that is the only difference.
- An item on several rows, such as an order delivered in three parts, is added
  up first. For prices per unit, choose the total of each row instead.
- Rows with no item cannot be matched. They count as only in their own list, and
  stay to look into until you correct the list.

## The same by hand

It is worth being able to do this yourself, to test a result or explain it. In
Excel, with orders in column A and amounts in column B of the sheets `Agreed`
and `Billed`:

1. In `Agreed`, find what was billed for each order, adding up split bills:
   `=SUMIFS(Billed!B:B, Billed!A:A, A2)`
2. Find orders that were never billed: `=COUNTIF(Billed!A:A, A2)=0`
3. In `Billed`, find charges nobody agreed: `=COUNTIF(Agreed!A:A, A2)=0`
4. Subtract the two totals. The differences you found must add up to the same
   amount. If they do not, something is still missing.

Step 4 is the one most often skipped, and the one that catches mistakes. It is
what **Why the totals differ** does. `VLOOKUP` alone finds only the first of
several bills for an order, and says nothing about charges you never agreed.
