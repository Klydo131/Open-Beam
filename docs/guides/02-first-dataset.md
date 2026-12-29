# 2. Start Open Beam and see your data

A *dataset* is a table Open Beam makes available. This guide starts Open Beam
with the included sample, creates your administrator account, and then swaps
in a file of your own.

## Step 1: Create your configuration

Copy the example configuration:

```bash
cp beam.example.toml beam.toml
```

On Windows Command Prompt use `copy beam.example.toml beam.toml`.

It already describes one dataset, the sample file in `examples/sales.csv`:

```toml
[[dataset]]
name = "sales"
path = "examples/sales.csv"
key = "order_id"
```

## Step 2: Start Open Beam

```bash
cargo run --release -- --config beam.toml
```

You should see:

```text
Open Beam 0.2.0 serving 2 dataset(s)
  Open in your browser:        http://127.0.0.1:8787/
  Data feed (Excel, Power BI): http://127.0.0.1:8787/odata/
  No accounts yet. Open the address above to create the administrator.
```

Leave this window open. Press `Ctrl+C` to stop.

## Step 3: Create the administrator account

1. Open <http://127.0.0.1:8787/> in a web browser.
2. Choose a username and a password of at least 15 characters.
3. Select **Create administrator**.

![The first-run page asking for an administrator username and password](../images/screens/setup.png)

This page appears only once. Afterwards everyone signs in, and the
administrator adds further accounts (see [Manage accounts](05-manage-accounts.md)).

Accounts are stored in `beam-accounts.sqlite`, beside `beam.toml`. That file
is yours: it is not part of the project and Git ignores it.

## Step 4: Look at your data

The home page starts with what needs you: differences still to be decided in
your saved [checks](12-check-two-lists.md), watches that found something, and
files waiting for your review. Your datasets come below. Select **sales**.

![The home page, with what needs you above the datasets](../images/screens/datasets.png)

- Select a column heading to sort by it. Select it again to reverse the order.
- Use **Show rows where** to filter, for example `region` *equals* `Europe`.
  In Advanced mode, a second condition can follow after **and**. Chart, Pivot
  and downloads keep both.
- Use **Next** and **Previous** to page through large tables.

![A dataset shown as a table with a filter applied](../images/screens/table.png)

## Step 5: Draw a chart

Select **Chart** above the table.

1. Under **Show**, choose what to measure: the number of rows, or the sum,
   average, smallest or largest value of a number column.
2. Under **by**, choose the column to group by.
3. If you group by a date, choose whether **dates** are grouped by day, month,
   quarter or year.
4. Choose **bars** or **a line**, then select **Draw**.

![A bar chart of units sold by product, with the same figures in a table below](../images/screens/chart.png)

**values as** shows each figure as it is, as a **% of total** of every
row (not only the groups drawn), or, for dates and numbers, as a
**running total**. The table under the chart lists both the figure and
how it is shown. These are offered for counts and sums only, and a
verified question is saved from the plain values.

The figures behind the chart are listed underneath it. A filter you set on
the Table view still applies when you switch to the Chart view, so you can
chart just the rows you are looking at.

Bar charts show the 24 largest groups. Line charts show up to 120 points; if
there are more, group dates by a longer period.

### Calculated columns

Open **Calculated columns** above a table to add a column worked out by a
formula, as in Excel or Google Sheets: name it (`with_tax`), write the
formula (`amount * 1.12`), and select **Add column**. It can then be
sorted, filtered, charted, put in a Pivot and downloaded like any other.

- Operators: `+ - * /`, `&` to join text, and `= <> < > <= >=` to compare.
- Functions: `IF`, `AND`, `OR`, `NOT`, `ISBLANK`, `ROUND`, `ABS`, `MIN`,
  `MAX`, `YEAR`, `MONTH`, `DAY`, `UPPER`, `LOWER`, `TRIM`, `LEN`, `LEFT`,
  `RIGHT`. Text goes in double quotes: `IF(region = "EU", amount, 0)`.
  A column name may also be written in brackets, as in Excel tables: `[amount]`.
- A date plus a number is that many days later; one date minus another is
  the number of days between them.
- Unlike a spreadsheet, an empty value stays empty rather than counting as
  0, so missing data never turns quietly into zeros in a total. Write
  `IF(ISBLANK(amount), 0, amount)` when you do want a zero. Dividing by
  zero gives an empty value.
- Up to three per view. The columns live in the page's address, so a
  [saved view](#saved-views), a bookmark or a link to a colleague keeps them. A downloaded workbook's
  About sheet lists each one's formula.
- A formula can only read the row it is on. It is checked before it runs:
  a name that is not a column, or a value of the wrong kind, is explained
  instead.

### Saved views

Filter, sort, choose columns or add calculated ones until the table shows
what you need, then type a name beside **Save this view as** and select
**Save view**.

- Your views are listed above the table, and in **Details** when you choose
  the dataset on the home page.
- Nobody else sees them in Open Beam, administrators included. To show one
  to a colleague, send them the page's address; they see it only if they
  may read the dataset.
- What is kept is the way of looking, not the rows: opening a view always
  shows the data as it is now.
- To change a view, open it, change it, and save it under the same name. To
  remove it, open it and select **Remove this view**.
- Up to 50 for each dataset. They are deleted with the dataset.

### Two groupings at once: Pivot

Select **Pivot** to see one figure for every pair of groups, as an Excel
PivotTable or a Power BI matrix shows it: for example the sum of `amount`
for each `region` across each month of `sold_on`.

- Totals for each row, each column and everything are worked out from the
  rows themselves, not by adding up the cells, so they are right for
  averages, smallest and largest values too.
- Darker cells hold larger values; the number is always written as well.
- Select a row's name to open the rows behind it.
- **as** shows each figure as it is, or as a share: **% of row**, **% of
  column** or **% of grand total**, following Excel's rules (in % of row,
  every row's total is 100%). Shares are offered for counts and sums,
  which add up; a share of an average would mean nothing.
- **Download Excel** writes the pivot as shown, figures as numbers (shares
  as percentages Excel can calculate with), with an About sheet.
- Up to 12 columns (the largest) and 200 rows are shown; the totals always
  cover every row. A filter from the Table view still applies.

## Step 6: Use your own file

1. Create a folder named `data` inside the Open Beam folder and put a CSV or
   Parquet file in it. The `data` folder is ignored by Git, so your files are
   never committed by accident.
2. Add a dataset to `beam.toml`:

   ```toml
   [[dataset]]
   name = "orders"
   path = "data/orders.csv"
   key = "order_id"
   ```

   - `name` is what people will see. Use letters, digits and underscores.
   - `path` is the file, relative to `beam.toml`.
   - `key` is a column whose values are unique and never empty. Leave it out
     if you have none and Open Beam will number the rows in a `_row` column.

3. Stop Open Beam with `Ctrl+C` and start it again.

Column names are tidied so every tool can use them: spaces and symbols become
underscores.

## If something goes wrong

| Message | What to do |
| --- | --- |
| `cannot read beam.toml` | Run the command from the Open Beam folder, or pass the full path with `--config`. |
| `dataset '...': cannot read ...` | Check the `path` and that the file exists. |
| `key column '...' does not exist` | The `key` must match a column header exactly. |
| `cannot listen on 127.0.0.1:8787` | Another program is using the port. Change `bind` to another port such as `127.0.0.1:8788`. |
| The browser shows **Sign in** but you have forgotten the password | See *Locked out* in [Manage accounts](05-manage-accounts.md). |

Next: [Connect Excel and Power BI](03-connect-excel-and-power-bi.md).
