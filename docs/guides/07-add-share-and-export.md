# 7. Add, share and export data

## Add a file

1. Select **Add data**.
2. Choose a file:
   - **CSV** (also `.tsv` and `.txt`)
   - **Excel workbook** (`.xlsx`). The first sheet is used, and dates stay dates.
   - **Parquet**
3. Select **Upload and review**.
4. Check the review page:
   - **Which lines are rows** appears when the file has more in it than a
     table. See [Files with a heading or totals](#files-with-a-heading-or-totals).
   - **Checks** points out rows that are completely empty, rows that repeat
     an earlier row exactly, and columns with no values. Tick what you want
     tidied. Empty rows are ticked for you; repeated rows are left to you,
     because sometimes identical rows are genuine.
   - **Numbers and dates kept as text** appears when a column holds
     numbers written with thousands separators or currency signs
     (`$1,234.50`, `1.234,50 €`, `(20.00)` for a negative), percentages
     (`12%`), or dates not written year first (`03/04/2024`). Excel and
     Google Sheets would convert these as the file opens, guessing the day
     and month order from your computer's settings. Open Beam guesses
     nothing: it says how many values fit each reading, shows an example,
     and counts any value that would be left empty. A clear reading is
     ticked for you; when the values fit both day-first and month-first,
     the column stays text until you choose. Codes with leading zeros
     (postal codes, phone and account numbers) are never offered as
     numbers.
   - **Name** is suggested from the file name. Change it if you like.
   - The first rows are shown so you can see the file was read correctly.
5. Select **Save dataset**. Only now does it become a dataset that can be
   charted, shared and opened in Excel or Power BI.

Until you save, the file is a draft that only you can see, not even
administrators. **Discard draft** deletes it. Drafts you neither save nor
discard are deleted after 7 days. Files you haven't reviewed yet are listed on
your home page until you do.

Tidying never edits your file. It is applied whenever the dataset is read, so
the original is always there.

![The review page: checks for empty and repeated rows, the name, and a preview](../images/screens/review.png)

Files are limited to 1,000
columns, and to 50 MB by
default; an administrator can change this with `max_upload_mb` in
`beam.toml`.

Open Beam stores its own copy of the file. Changing the original afterwards
does not change the dataset until you [update it](#update-it-with-a-new-file).

![The Add data page with a file chosen](../images/screens/add-data.png)

## Files with a heading or totals

A carrier's statement or a printed report often starts with a name and a period
and ends with a total. Add it as it is. Open Beam looks for the row that holds
the column names and leaves out the lines that are not rows:

| Line | Left out when |
| --- | --- |
| Heading | it is above the column names, or is printed again above them on the next page |
| Column names again | it repeats the column names |
| Total | it starts with a word such as `Total`, `Subtotal` or `Grand total` and has empty cells beside it, or its figure is what the rows above add up to |
| Note | it is below the rows, after an empty line or a total, and holds no amount |

**Below the column names, a line with an amount is only left out if it is a
total.** A fuel
surcharge or a tax without an order number stays, so a check finds it.

The review page lists every line it leaves out, with its row number as Excel
shows it. If something is wrong, open **Not right?**, type the row that holds
the column names and select **Read again**, or select **Keep every line**.
Nothing is lost: after saving, the lines are still listed on the **Sharing** tab
for whoever manages the dataset.

**The file's own totals are checked.** When a total is not what its rows add up
to, the page says which row, what it says and what the rows come to. A row may be
missing from the file, or the bill may be added up wrongly.

Good to know:

- Totals are recognised in English. For a list in another language, a total is
  found only when its figure fits the rows and nothing else is on its line.
- If the total of the first group in a report is wrong, that line stays as a row,
  because `Cebu Total` could also be a name.
- Column names that are mostly numbers, such as years, are not looked for: type
  their row yourself.
- A line that only names a group, such as `Route: Cebu` above its shipments,
  stays as a row.
- Only the first sheet of a workbook is read.

## Update it with a new file

When next week's file arrives, update the dataset instead of adding another.
Its name, sharing, descriptions, saved views, checked answers, decisions and watches
stay, and so do the Excel and Power BI files that read it.

1. Open the dataset and select **Update data**. (Adding the file the usual way
   works too: the review page offers **Compare with** when the columns match.)
2. Choose the file and select **Upload and compare**.
3. See what would change before anything does:
   - how many rows are new, gone or changed;
   - **Why the totals move**: each total now and after, split into the rows
     gone, the rows added and the rows changed. The parts always add up;
   - the first changed rows, old value beside new.
4. Select **Use this version**, or **Not now** to leave things as they are.

Rows are matched by a column that is never empty or repeated in either file,
such as an order number. If several could do, Open Beam picks the one that
leaves most values as they were, and you can choose another. If none can, a
row that was edited counts as one gone and one added, and the page says so.

The new file needs the same column names, in any order, and the same kind of
values in each. Its heading and totals are found again, so they may be longer or
shorter than last week's. It is tidied the way you chose for the first one. A column
of text stays text, even when every new value looks like a number.

The version before is kept. On the **Sharing** tab, **Compare the two** shows
what changed and **Use the other version** goes back; pressing it again
returns to the newer one. Only one other version is kept, and only you and
administrators can see it.

## Make one table from two

On the **Add data** page, select **Combine two datasets** to look up columns
from one dataset in another, or to stack the rows of both. See
[Combine and clean data](04-combine-and-clean-data.md#in-the-browser).

## Who can see it

A dataset you add is visible to you and to administrators only, until you
share it.

1. Open the dataset and select the **Sharing** tab.
2. Choose a colleague and select **Share**. People in your contacts are listed
   first.
3. To undo, select **Stop sharing** beside their name.

People you share with can view, chart and download the dataset, and load it
into Excel or Power BI. They cannot share it onwards or delete it.

To delete a dataset, use the **Sharing** tab, tick the confirmation and
select **Delete dataset**.

## Contacts

The **People** page lists everyone with an account. Select **Add contact**
beside the colleagues you work with most. Contacts are personal: nobody is told
when you add them.

![The People page with one contact](../images/screens/people.png)

## Take data somewhere else

Every table has a **Use this data somewhere else** panel.

| To use it in | Do this |
| --- | --- |
| Excel | Select **Download Excel** and open the file. |
| Google Sheets | Select **Download Excel**, then in Sheets choose **File → Import → Upload**. Numbers and dates stay numbers and dates, and the data arrives as a table. A CSV would be read again by Sheets, which can turn codes into numbers and guess the date order. |
| Power BI Desktop (Windows) | Open the **connection file** from the panel: Power BI starts on this server's feed, asks for your Open Beam sign-in, and lists the datasets to tick. The file holds the address only, never a password. |
| Power BI or Excel, kept up to date | Choose **Get Data → OData feed**, enter the address shown, and sign in with **Basic** using your Open Beam username and password. Refreshing fetches the latest data. |

Downloads contain exactly what is on screen: the same filter, sort and columns,
up to 100,000 rows. For more rows, use the Power BI or Excel connection.

An Excel download holds the rows as a named table, which Power BI and Google
Sheets read as one, and an **About** sheet: the dataset, its description,
the filter and sort, when the file was made, and each column's type and
meaning. Whole numbers of 16 digits or more are written as text, because
Excel keeps only 15 digits and would silently change the rest to zeros.

Scheduled refresh in the Power BI service, as opposed to Power BI Desktop,
may need an on-premises data gateway for a feed signed in with Basic:
Microsoft's connector page says so, though some users report otherwise.
Check it on your own tenant before relying on it.

Google Sheets cannot connect live yet: Sheets fetches data from Google's
servers, which cannot sign in to Open Beam on your computer.

In **Advanced** mode the panel also gives the address and a Power Query
formula for exactly the view on screen.

## Known limits when reading files

These are on the list to improve. Until then, check the review page.

- **Text encoding.** Files must be UTF-8 (the usual choice in "Save as CSV
  UTF-8"). Files saved as Latin-1 or "Unicode text" (UTF-16) are refused.
- **A first row of numbers** (for example `2023,2024`) is read as data, not as
  column names, and the columns are named `column0`, `column1`.
- **Dates such as 01/02/2024** stay text until you choose day first or
  month first on the review page. Files added before this was possible
  keep the order they were read with; add the file again to choose.
- **Times with a time-zone offset** are kept as text.
- **Excel formulas** are read using the value Excel last saved. A formula that
  was never calculated arrives empty.
- **Excel downloads** are limited by Excel itself to 16,384 columns and 32,767
  characters per cell; Open Beam says so and suggests CSV instead.

