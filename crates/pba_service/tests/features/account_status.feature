Feature: Account status
  An account is active, settling, frozen or closed. Each leg of an operation
  checks its own account. Active allows everything. Settling allows refunds
  in, money out and post or void of holds, and refuses money in and spending.
  Frozen allows only post or void of holds. Closed allows nothing.

  @api
  Scenario Outline: <operation> when the <account> account is <status>
    Given a PB account and a normal account with money, a payment and pending holds
    When I set the <account> account status to "<status>"
    And I attempt the operation "<operation>"
    Then the operation is <result>

    Examples:
      | account | operation                          | status   | result  |
      | PB      | a deposit                          | active   | allowed |
      | PB      | a deposit                          | settling | refused |
      | PB      | a deposit                          | frozen   | refused |
      | normal  | a normal deposit                   | active   | allowed |
      | normal  | a normal deposit                   | settling | refused |
      | normal  | a normal deposit                   | frozen   | refused |
      | PB      | a payment                          | active   | allowed |
      | PB      | a payment                          | settling | refused |
      | PB      | a payment                          | frozen   | refused |
      | PB      | a payment refund                   | active   | allowed |
      | PB      | a payment refund                   | settling | allowed |
      | PB      | a payment refund                   | frozen   | refused |
      | PB      | a withdrawal                       | active   | allowed |
      | PB      | a withdrawal                       | settling | allowed |
      | PB      | a withdrawal                       | frozen   | refused |
      | normal  | a normal withdrawal                | active   | allowed |
      | normal  | a normal withdrawal                | settling | allowed |
      | normal  | a normal withdrawal                | frozen   | refused |
      | PB      | a transfer to the PB account       | active   | allowed |
      | PB      | a transfer to the PB account       | settling | refused |
      | PB      | a transfer to the PB account       | frozen   | refused |
      | normal  | a transfer to the PB account       | active   | allowed |
      | normal  | a transfer to the PB account       | settling | refused |
      | normal  | a transfer to the PB account       | frozen   | refused |
      | PB      | a reversal                         | active   | allowed |
      | PB      | a reversal                         | settling | allowed |
      | PB      | a reversal                         | frozen   | refused |
      | normal  | a reversal                         | active   | allowed |
      | normal  | a reversal                         | settling | allowed |
      | normal  | a reversal                         | frozen   | refused |
      | PB      | posting the pending deposit        | active   | allowed |
      | PB      | posting the pending deposit        | settling | allowed |
      | PB      | posting the pending deposit        | frozen   | allowed |
      | PB      | voiding the pending deposit        | frozen   | allowed |
      | normal  | posting the pending normal deposit | settling | allowed |
      | normal  | posting the pending normal deposit | frozen   | allowed |
      | PB      | posting the pending transfer       | frozen   | allowed |
      | normal  | posting the pending transfer       | frozen   | allowed |
      | PB      | posting the pending refund         | settling | allowed |
      | PB      | posting the pending refund         | frozen   | allowed |

  # The close rules refuse to close an account that holds money or holds, so
  # these accounts are closed in PG directly, like an account closed before
  # the rules existed.
  @api
  Scenario Outline: <operation> when the <account> account was closed before the close rules
    Given a PB account and a normal account with money, a payment and pending holds
    When the <account> account's status is set to "closed" directly in the database
    And I attempt the operation "<operation>"
    Then the operation is refused

    Examples:
      | account | operation                          |
      | PB      | a deposit                          |
      | normal  | a normal deposit                   |
      | PB      | a payment                          |
      | PB      | a payment refund                   |
      | PB      | a withdrawal                       |
      | normal  | a normal withdrawal                |
      | PB      | a transfer to the PB account       |
      | normal  | a transfer to the PB account       |
      | PB      | a reversal                         |
      | normal  | a reversal                         |
      | PB      | posting the pending deposit        |
      | PB      | voiding the pending deposit        |
      | normal  | posting the pending normal deposit |
      | PB      | posting the pending transfer       |
      | normal  | posting the pending transfer       |
      | PB      | posting the pending refund         |

  @api
  Scenario: An unknown status on a PB account is a validation error
    Given a new PB account
    When I try to set the PB account status to "paused"
    Then the operation fails with "Validation"
    And the PB account status is "active"

  @api
  Scenario: An unknown status on a normal account is a validation error
    Given a new normal account
    When I try to set the normal account status to "paused"
    Then the operation fails with "Validation"
    And the normal account status is "active"

  @api
  Scenario Outline: A PB account can go from <from> to <to>
    Given a new PB account
    When I set the PB account status to "<from>"
    And I try to set the PB account status to "<to>"
    Then the account status should be "<to>"
    And the PB account status is "<to>"

    Examples:
      | from     | to       |
      | active   | settling |
      | settling | active   |
      | settling | frozen   |
      | frozen   | settling |
      | active   | frozen   |
      | frozen   | active   |
      | active   | closed   |
      | settling | closed   |
      | frozen   | closed   |
      | active   | active   |
      | closed   | closed   |

  @api
  Scenario Outline: A closed PB account can't become <to>
    Given a new PB account
    When I set the PB account status to "closed"
    And I try to set the PB account status to "<to>"
    Then the operation fails with "InvalidStatusTransition"
    And the PB account status is "closed"

    Examples:
      | to       |
      | active   |
      | settling |
      | frozen   |

  @api
  Scenario Outline: A normal account can go from <from> to <to>
    Given a new normal account
    When I set the normal account status to "<from>"
    And I try to set the normal account status to "<to>"
    Then the account status should be "<to>"
    And the normal account status is "<to>"

    Examples:
      | from     | to       |
      | active   | settling |
      | settling | frozen   |
      | frozen   | active   |
      | settling | closed   |

  @api
  Scenario: A closed normal account can't become active
    Given a new normal account
    When I set the normal account status to "closed"
    And I try to set the normal account status to "active"
    Then the operation fails with "InvalidStatusTransition"
    And the normal account status is "closed"

  # An account closes only when it holds no money and no holds. Its
  # TigerBeetle accounts close with it, so a transfer that races the close is
  # refused by TigerBeetle.

  @api
  Scenario: A PB account that holds money can't be closed
    Given a "health" account exists for holder "close-pb-01" with origin IFSC "HDFC0096201" and account number "9096201001"
    And the account has 3000 in self-pool and 2000 in others-pool
    When I try to set the PB account status to "closed"
    Then the operation fails with "AccountNotEmpty"
    And the PB account status is "active"
    And TigerBeetle has the PB account open

  @api
  Scenario: A PB account with an open hold can't be closed until the hold is voided
    Given a "health" account exists for holder "close-pb-02" with origin IFSC "HDFC0096202" and account number "9096202001"
    When I create a pending deposit of 2000 from IFSC "HDFC0096202" account "9096202001" with timeout 120 seconds
    And I try to set the PB account status to "closed"
    Then the operation fails with "AccountHasPendingTransactions"
    And the PB account status is "active"
    When I attempt to void the pending deposit
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the PB account closed

  @api
  Scenario: A PB account emptied by a payment closes, and stays closed
    Given a "health" account exists for holder "close-pb-03" with origin IFSC "HDFC0096203" and account number "9096203001"
    And the account has 3000 in self-pool and 2000 in others-pool
    When I pay 5000 to merchant "HOSP60" with MCC "8062" described as "empty-before-close"
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the PB account closed
    When I try to set the PB account status to "active"
    Then the operation fails with "InvalidStatusTransition"

  @api
  Scenario: A normal account closes only when empty
    Given a normal account exists for holder "close-na-01"
    And the normal account has balance 4000
    When I try to set the normal account status to "closed"
    Then the operation fails with "AccountNotEmpty"
    When I withdraw 4000 paisa from the normal account
    And I try to set the normal account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the normal account closed

  @api
  Scenario: A normal account with an open hold can't be closed
    Given a normal account exists for holder "close-na-02"
    When I create a pending deposit of 3000 paisa to the normal account with timeout 120
    And I try to set the normal account status to "closed"
    Then the operation fails with "AccountHasPendingTransactions"
    And the normal account status is "active"

  @api
  Scenario: Closing again completes a close whose PG write was lost
    Given a new PB account
    When I set the PB account status to "closed"
    And the PB account's status is set to "active" directly in the database
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"
    And TigerBeetle has the PB account closed

  # A repeat of a post or void already applied answers with the row (D13),
  # whatever the account's status now: the row is checked before the account.

  @api
  Scenario: Voiding a voided deposit again after the account closed returns the voided row
    Given a "health" account exists for holder "close-pb-06" with origin IFSC "HDFC0096206" and account number "9096206001"
    When I create a pending deposit of 2000 from IFSC "HDFC0096206" account "9096206001" with timeout 120 seconds
    And I void the pending deposit
    And I set the PB account status to "closed"
    And I void the pending deposit
    Then the deposit hold has 1 row, all "voided"

  @api
  Scenario: Posting a posted deposit again after the account closed returns the posted row
    Given a "health" account exists for holder "close-pb-07" with origin IFSC "HDFC0096207" and account number "9096207001"
    When I create a pending deposit of 2000 from IFSC "HDFC0096207" account "9096207001" with timeout 120 seconds
    And I post the pending deposit
    And I withdraw 2000
    And I set the PB account status to "closed"
    And I post the pending deposit
    Then the deposit hold has 1 row, all "posted"

  @api
  Scenario: Voiding a voided refund again after the account closed returns the voided refund
    Given a "health" account exists for holder "close-pb-08" with origin IFSC "HDFC0096208" and account number "9096208001"
    And the account has 3000 in self-pool and 2000 in others-pool
    When I pay 5000 to merchant "HOSP60" with MCC "8062" described as "refund-replay-after-close"
    And I initiate a pending refund of 1000 paisa from the last payment
    And I void the pending refund
    And I set the PB account status to "closed"
    And I void the pending refund
    Then the refund is successful
    And the refund status is "voided"

  @api
  Scenario: Voiding a voided normal deposit again after the account closed returns the voided row
    Given a normal account exists for holder "close-na-03"
    When I create a pending deposit of 3000 paisa to the normal account with timeout 120
    And I void the normal account deposit
    And I set the normal account status to "closed"
    And I void the normal account deposit
    Then the deposit status is "voided"

  @api
  Scenario: Voiding a voided transfer again after its source account closed returns the voided transfer
    Given a normal account exists for holder "close-na-04"
    And the normal account has balance 1500
    And a "food" account exists for holder "close-na-04" with origin IFSC "HDFC0096404" and account number "9096404001"
    When I create a pending transfer of 1500 paisa from the normal account to the PB account with timeout 120
    And I void the transfer
    And I withdraw 1500 paisa from the normal account
    And I set the normal account status to "closed"
    And I void the pending transfer
    Then the transfer is successful
    And the transfer status field is "voided"

  # A status change waits a bounded time for the account's row lock, so a
  # change stuck on TigerBeetle can't tie up the connection pool.

  @api
  Scenario: A status change gives up when another one holds the account too long
    Given a new PB account
    When I try to set the PB account status to "frozen" while another transaction holds the account
    Then the operation fails with "InternalServer"
    And the error message contains "another status change on this account is in progress; retry"
    And the PB account status is "active"

  @api
  Scenario: TigerBeetle refuses a deposit that reaches it after the close
    Given a "health" account exists for holder "close-pb-05" with origin IFSC "HDFC0096205" and account number "9096205001"
    When I set the PB account status to "closed"
    And the PB account's status is set to "active" directly in the database
    And I attempt to deposit 1000 from IFSC "HDFC0096205" account "9096205001"
    Then the deposit should be rejected as account not active
    And the self contribution should be 0
