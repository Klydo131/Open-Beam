# 12. Check two lists

Much careful work comes down to laying one list beside another:

| First list | Second list | You find |
|---|---|---|
| Agreed prices | Carrier's invoice | Overcharges, and charges for things you never shipped |
| Orders placed | Goods received | Short deliveries and missing orders |
| Stock in the system | Stock counted | Differences to count again |
| Shipments sent | Proofs of delivery | Deliveries nobody has confirmed |

## Check them

1. [Add both files](07-add-share-and-export.md#add-a-file) as datasets.
2. On the **Datasets** page, select **Check two lists** and choose them.
3. Under **Match**, choose the column that names the item in each list, such as
   the order number, and the amounts that should be equal. Leave the amounts
   out to check only which items are there.
4. If small differences do not matter, type what to allow: an amount such as
   `5`, or a share of the first amount such as `2%`.
5. Select **Check**.

## Read the result

- **Agree, different, only in one list**: how many items of each.
- **Why the totals differ**: from the first total to the second, one line for
  each reason. The lines always add up.
- **Probably the same, written differently**: items such as `PO-0012` and
  `PO 12`. They still count as missing. Whether they are the same is yours
  to decide.
- **Items**: the largest differences first. Select an amount to see the rows
  behind it. **Download Excel** holds every item that does not agree, to work
  through or send to the other party.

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
- Rows with no item cannot be matched. They count as only in their own list.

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
