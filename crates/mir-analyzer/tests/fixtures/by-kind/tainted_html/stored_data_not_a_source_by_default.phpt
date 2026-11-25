===description===
Without `taintStored`, the session and database rows aren't sources.
===config===
<mir>
  <issueHandlers>
    <MixedArrayAccess errorLevel="suppress"/>
    <PossiblyInvalidArgument errorLevel="suppress"/>
  </issueHandlers>
</mir>
===file===
<?php
function guestbook(mysqli $db): void {
    echo $_SESSION['name'];
    $result = mysqli_query($db, 'SELECT comment FROM guestbook');
    $row = mysqli_fetch_assoc($result);
    if (is_array($row)) {
        echo (string) $row['comment'];
    }
}
