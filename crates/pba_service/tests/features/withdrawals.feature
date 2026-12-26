Feature: Withdrawals
  Withdrawals can only be made from the self-contribution pool.
  All amounts are in paisa (1 INR = 100 paisa).

  Scenario: Withdraw from self-pool
    Given a "health" account exists for holder "66666666-6666-6666-6666-666666666666" with origin IFSC "HDFC0006666" and account number "6666666666"
    And the account has 5000 in self-pool and 3000 in others-pool
    When I withdraw 2000
    Then the withdrawal should succeed with amount 2000

  Scenario: Withdrawal of exact self-pool balance
    Given a "health" account exists for holder "68686868-6868-6868-6868-686868686868" with origin IFSC "HDFC0068686" and account number "6868686868"
    And the account has 5000 in self-pool and 3000 in others-pool
    When I withdraw 5000
    Then the withdrawal should succeed with amount 5000
    And the self contribution should be 0
    And the others contribution should be 3000

  Scenario: Withdrawal exceeding self-pool is rejected
    Given a "health" account exists for holder "77777777-7777-7777-7777-777777777777" with origin IFSC "HDFC0007777" and account number "7777777777"
    And the account has 1000 in self-pool and 5000 in others-pool
    When I attempt to withdraw 999999
    Then the withdrawal should be rejected as insufficient funds

  Scenario: Withdrawal on a frozen account is rejected
    Given a "health" account exists for holder "78787878-7878-7878-7878-787878787878" with origin IFSC "HDFC0078787" and account number "7878787878"
    And the account has 5000 in self-pool and 0 in others-pool
    And the account is frozen
    When I attempt to withdraw 1000
    Then the withdrawal should be rejected as account not active

  Scenario: Withdrawal on a closed account is rejected
    Given a "health" account exists for holder "79797979-7979-7979-7979-797979797979" with origin IFSC "HDFC0079797" and account number "7979797979"
    And the account is closed
    When I attempt to withdraw 1000
    Then the withdrawal should be rejected as account not active

  Scenario: Withdrawal echoes the supplied gateway_ref
    Given a "health" account exists for holder "7A7A7A7A-7A7A-7A7A-7A7A-7A7A7A7A0099" with origin IFSC "HDFC007A7A9" and account number "707070099"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 with gateway ref "gw-api-wd-99"
    Then the withdrawal should succeed with amount 1000
    And the withdrawal response should echo gateway ref "gw-api-wd-99"

  # Two-phase withdrawals through WithdrawFromPBAccount. A hold reserves the
  # money until it is posted (the payout succeeded) or voided (it failed).

  @api
  Scenario: A withdrawal returns its id and status, and is listed with the account's transactions
    Given a "health" account exists for holder "wd-ada-01" with origin IFSC "HDFC0051001" and account number "9051001001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 2000 paisa from the PB account
    Then the withdrawal is "settled"
    And the withdrawal has no destination
    And the PB account's transactions include the withdrawal as "settled"
    And the withdrawal's row names its posted TigerBeetle transfer of 2000 paisa from the PB account
    And the withdrawal's row has no correlation_id and no timeout
    And the self contribution should be 3000

  @api
  Scenario: A pending withdrawal holds the money until it is posted
    Given a "health" account exists for holder "wd-ben-01" with origin IFSC "HDFC0051002" and account number "9051002001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account
    Then the withdrawal is "pending"
    And the self contribution should be 5000
    And the pending debits from self should be 2000
    And the available self should be 3000
    When I post the PB withdrawal
    Then the withdrawal is "settled"
    And the self contribution should be 3000
    And the pending debits from self should be 0
    And the available self should be 3000
    When I post the PB withdrawal
    Then the withdrawal is "settled"
    When I attempt to void the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A voided pending withdrawal gives the money back
    Given a "health" account exists for holder "wd-cat-01" with origin IFSC "HDFC0051003" and account number "9051003001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account
    And I void the PB withdrawal
    Then the withdrawal is "voided"
    And the self contribution should be 5000
    And the available self should be 5000
    When I void the PB withdrawal
    Then the withdrawal is "voided"
    When I attempt to post the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"

  @api
  Scenario: A pending withdrawal that times out is voided
    Given a "health" account exists for holder "wd-dan-01" with origin IFSC "HDFC0051004" and account number "9051004001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And I attempt to post the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"
    When I void the PB withdrawal
    Then the withdrawal is "voided"
    And the self contribution should be 5000
    And the available self should be 5000

  @api
  Scenario: The timeout poller records a withdrawal TigerBeetle posted as settled
    Given a "health" account exists for holder "wd-eve-01" with origin IFSC "HDFC0051005" and account number "9051005001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account
    And I post the PB withdrawal
    And the withdrawal hold's rows are put back to pending with timeout 1 second
    And I wait 3 seconds for the timeout poller
    Then the withdrawal hold has 1 row, all "settled"
    And the self contribution should be 3000

  # TigerBeetle expires a hold on its own. Until the poller records the
  # expiry the row says pending, and a post or void learns of it from
  # TigerBeetle.
  @api
  Scenario: Posting a withdrawal hold TigerBeetle expired before the poller is refused
    Given a "health" account exists for holder "wd-vic-01" with origin IFSC "HDFC0051022" and account number "9051022001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the withdrawal hold
    And I attempt to post the PB withdrawal
    Then the withdrawal fails with "TransactionNotPending"
    And the withdrawal hold has 1 row, all "voided"
    And the self contribution should be 5000
    And the available self should be 5000

  @api
  Scenario: Voiding a withdrawal hold TigerBeetle expired before the poller succeeds
    Given a "health" account exists for holder "wd-wes-01" with origin IFSC "HDFC0051023" and account number "9051023001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 2000 paisa from the PB account with timeout 1 second
    And I wait 3 seconds for the timeout poller
    And the poller has not yet recorded the expiry of the withdrawal hold
    And I void the PB withdrawal
    Then the withdrawal is "voided"
    And the withdrawal hold has 1 row, all "voided"
    And the self contribution should be 5000
    And the available self should be 5000

  @api
  Scenario: A withdrawal stores and returns a bank account destination
    Given a "health" account exists for holder "wd-fay-01" with origin IFSC "HDFC0051006" and account number "9051006001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account to IFSC "HDFC0009999" account "XXXXXX1234"
    Then the withdrawal is "settled"
    And the withdrawal's destination is IFSC "HDFC0009999" account "XXXXXX1234"

  @api
  Scenario: A pending withdrawal keeps its VPA destination when posted
    Given a "health" account exists for holder "wd-gus-01" with origin IFSC "HDFC0051007" and account number "9051007001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account to VPA "holder@okbank"
    Then the withdrawal's destination is VPA "holder@okbank"
    When I post the PB withdrawal
    Then the withdrawal is "settled"
    And the withdrawal's destination is VPA "holder@okbank"

  @api
  Scenario Outline: A withdrawal with a bad bank account destination is refused: <case>
    Given a "health" account exists for holder "wd-hal-01" with origin IFSC "HDFC0051008" and account number "9051008001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to withdraw 1000 paisa from the PB account to IFSC "<ifsc>" account "<account>"
    Then the withdrawal fails with "Validation"
    And the error message contains "<field>"
    And the self contribution should be 5000

    Examples:
      | case                         | ifsc        | account                | field                      |
      | a malformed IFSC             | HDFC1234    | XXXXXX1234             | destination_ifsc           |
      | an IFSC with no account      | HDFC0009999 |                        | destination_account_masked |
      | an account number too long   | HDFC0009999 | XXXXXXXXXXXXXXXXX12345 | destination_account_masked |

  @api
  Scenario: A withdrawal with a VPA that has no handle is refused
    Given a "health" account exists for holder "wd-ivy-01" with origin IFSC "HDFC0051009" and account number "9051009001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to place a hold to withdraw 1000 paisa from the PB account to VPA "holder"
    Then the withdrawal fails with "Validation"
    And the error message contains "destination_vpa"
    And the available self should be 5000

  # A hold of zero would reserve nothing and wouldn't keep the account from
  # closing. A withdrawal of zero made at once is still accepted.
  @api
  Scenario: A withdrawal hold of 0 paisa is refused
    Given a "health" account exists for holder "wd-uma-01" with origin IFSC "HDFC0051021" and account number "9051021001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to place a hold to withdraw 0 paisa from the PB account
    Then the withdrawal fails with "Validation"
    And the error message contains "amount must be positive"
    And the available self should be 5000

  @api
  Scenario: A withdrawal made at once that names a timeout is refused
    Given a "health" account exists for holder "wd-xan-01" with origin IFSC "HDFC0051024" and account number "9051024001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I attempt to withdraw 1000 paisa from the PB account with timeout 60 seconds
    Then the withdrawal fails with "Validation"
    And the error message contains "only valid when pending=true"
    And the self contribution should be 5000

  @api
  Scenario: A withdrawal larger than what the self pool can give now is refused with what is available
    Given a "health" account exists for holder "wd-jay-01" with origin IFSC "HDFC0051010" and account number "9051010001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 4000 paisa from the PB account
    And I attempt to withdraw 2000 paisa from the PB account
    Then the withdrawal fails with "InsufficientFunds"
    And the error message contains "available 1000"
    And the self contribution should be 5000

  @api
  Scenario: A pending withdrawal can't be spent by a payment
    Given a "health" account exists for holder "wd-kit-01" with origin IFSC "HDFC0051011" and account number "9051011001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 4000 paisa from the PB account
    And I attempt to pay 2000 to merchant "HOSP51" with MCC "8062" described as "after a withdrawal hold"
    Then the payment should be rejected as insufficient funds
    And the available self should be 1000

  @api
  Scenario: A replayed withdrawal returns the same withdrawal
    Given a "health" account exists for holder "wd-lou-01" with origin IFSC "HDFC0051012" and account number "9051012001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-lou-1"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-lou-1"
    Then the replay returned the same withdrawal
    And the self contribution should be 4000

  # A replay returns the first withdrawal as it is now.
  @api
  Scenario: A replayed withdrawal hold that was posted returns it settled
    Given a "health" account exists for holder "wd-yul-01" with origin IFSC "HDFC0051025" and account number "9051025001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account with idempotency key "wd-key-yul-1"
    And I post the PB withdrawal
    And I place a hold to withdraw 1000 paisa from the PB account with idempotency key "wd-key-yul-1"
    Then the replay returned the same withdrawal
    And the withdrawal is "settled"
    And the self contribution should be 4000
    And the pending debits from self should be 0

  @api
  Scenario: A replayed withdrawal returns the first withdrawal after the PB account is frozen
    Given a "health" account exists for holder "wd-zed-01" with origin IFSC "HDFC0051026" and account number "9051026001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-zed-1"
    And I set the PB account status to "frozen"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-zed-1"
    Then the replay returned the same withdrawal
    And the withdrawal is "settled"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with a used idempotency key and a different amount is refused
    Given a "health" account exists for holder "wd-max-01" with origin IFSC "HDFC0051013" and account number "9051013001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account with idempotency key "wd-key-max-1"
    And I withdraw 2000 paisa from the PB account with idempotency key "wd-key-max-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "amount differs"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with a used idempotency key and a different destination is refused
    Given a "health" account exists for holder "wd-ned-01" with origin IFSC "HDFC0051014" and account number "9051014001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I withdraw 1000 paisa from the PB account to IFSC "HDFC0009999" account "XXXXXX1234" with idempotency key "wd-key-ned-1"
    And I withdraw 1000 paisa from the PB account to IFSC "ICIC0009999" account "XXXXXX9876" with idempotency key "wd-key-ned-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "destination_ifsc differs"
    And the self contribution should be 4000

  @api
  Scenario: A withdrawal with an idempotency key a payment used is refused
    Given a "health" account exists for holder "wd-oli-01" with origin IFSC "HDFC0051015" and account number "9051015001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I pay 1000 to merchant "HOSP51" with MCC "8062" described as "keyed payment" with idempotency key "wd-key-oli-1"
    And I withdraw 1000 paisa from the PB account with idempotency key "wd-key-oli-1"
    Then the withdrawal fails with "IdempotencyKeyConflict"
    And the error message contains "operation differs"
    And the self contribution should be 4000

  # The service has 10 database connections; 20 requests queue for them and
  # for the key's unique index. The self pool holds less than two
  # withdrawals, so a request that checks what is available after the first
  # one's transfer landed fails the balance check, looks its key up again
  # and replays too.
  @api
  Scenario: More concurrent same-key withdrawals than database connections make one withdrawal
    Given a "health" account exists for holder "wd-tia-01" with origin IFSC "HDFC0051020" and account number "9051020001"
    And the account has 5000 in self-pool and 0 in others-pool
    When 20 concurrent withdrawals of 3000 paisa from the PB account with idempotency key "wd-key-tia-1" are attempted
    Then all concurrent withdrawals return one withdrawal
    And the self contribution should be 2000

  @api
  Scenario Outline: A withdrawal hold when the PB account is <status>
    Given a "health" account exists for holder "wd-pam-01" with origin IFSC "HDFC0051016" and account number "9051016001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I set the PB account status to "<status>"
    And I attempt to place a hold to withdraw 1000 paisa from the PB account
    Then the operation is <result>

    Examples:
      | status   | result  |
      | active   | allowed |
      | settling | allowed |
      | frozen   | refused |

  @api
  Scenario Outline: A pending withdrawal on a <status> PB account can be <done>
    Given a "health" account exists for holder "wd-quy-01" with origin IFSC "HDFC0051017" and account number "9051017001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account
    And I set the PB account status to "<status>"
    And I attempt to <action> the PB withdrawal
    Then the operation is allowed
    And the withdrawal is "<result>"
    And the self contribution should be <self>
    And the available self should be <self>

    Examples:
      | status   | action | done   | result  | self |
      | settling | post   | posted | settled | 4000 |
      | frozen   | post   | posted | settled | 4000 |
      | frozen   | void   | voided | voided  | 5000 |

  # The close rules refuse to close an account with a hold (below), so this
  # account is closed in PG directly, like one closed before the rules.
  @api
  Scenario Outline: A pending withdrawal on a PB account closed before the close rules can't be <done>
    Given a "health" account exists for holder "wd-ray-01" with origin IFSC "HDFC0051018" and account number "9051018001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 1000 paisa from the PB account
    And the PB account's status is set to "closed" directly in the database
    And I attempt to <action> the PB withdrawal
    Then the operation is refused
    And the withdrawal hold has 1 row, all "pending"

    Examples:
      | action | done   |
      | post   | posted |
      | void   | voided |

  # A hold's money stays in the self pool until the hold is posted, so the
  # account isn't empty while it is pending.
  @api
  Scenario: A PB account with a pending withdrawal can't be closed until the withdrawal is posted
    Given a "health" account exists for holder "wd-abe-01" with origin IFSC "HDFC0051027" and account number "9051027001"
    And the account has 5000 in self-pool and 0 in others-pool
    When I place a hold to withdraw 5000 paisa from the PB account
    And I try to set the PB account status to "closed"
    Then the operation fails with "AccountNotEmpty"
    And the PB account status is "active"
    When I post the PB withdrawal
    And I try to set the PB account status to "closed"
    Then the account status should be "closed"

  @api
  Scenario: A deposit can't be posted as a withdrawal
    Given a "health" account exists for holder "wd-sue-01" with origin IFSC "HDFC0051019" and account number "9051019001"
    When I create a pending deposit of 5000 from IFSC "HDFC0051019" account "9051019001"
    And I attempt to post the last deposit as a PB withdrawal
    Then the withdrawal fails with "TransactionNotFound"
